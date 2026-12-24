//! The popup stack: layout, drawing and hit-testing of notification cards.
//!
//! Pure functions over a [`View`]: [`layout`] places everything in buffer pixels relative to
//! the popup surface, [`paint`] draws it, [`Layout::hit`] maps a pointer position to a card part.
//! The surface is as large as the stack; the space around the cards is transparent and not in
//! [`Layout::input_rects`], so clicks there reach the windows below.
//!
//! A card, top to bottom: the app's name (small, muted) with a close button, the summary, up
//! to [`BODY_LINES`] wrapped body lines, and a row of action buttons; a picture or app icon
//! sits on the left. A critical card has a stripe in the urgent colour, others in the accent.

use egui::Color32;

use super::center::{Card, DEFAULT_ACTION, Urgency, View};
use crate::canvas::Canvas;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;
use crate::tray::icon::scale_to_fit;

/// Card width in logical pixels.
pub const CARD_W: u32 = 360;
/// Space between cards.
const GAP: u32 = 8;
/// Padding inside a card.
const PAD: u32 = 12;
/// Icon size.
const ICON: u32 = 40;
/// Side of the close button's clickable square.
const CLOSE: u32 = 24;
/// Width of the urgency stripe.
const STRIPE: u32 = 4;
/// Corner radius of cards.
const RADIUS: u32 = 10;
/// Vertical space between a card's rows.
const ROW_GAP: u32 = 4;
/// Horizontal padding in a button.
const BUTTON_PAD: u32 = 10;
/// Most body lines shown.
pub const BODY_LINES: usize = 4;

/// A rectangle in buffer pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Rect {
    /// Whether `(x, y)` lies inside.
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let within = |v: f64, start: u32, len: u32| {
            v >= f64::from(start) && v < f64::from(start) + f64::from(len)
        };
        within(x, self.x, self.w) && within(y, self.y, self.h)
    }
}

/// A placed line of text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    x: u32,
    baseline: u32,
    text: String,
}

/// A placed action button.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Button {
    key: String,
    rect: Rect,
    label: Line,
}

/// One placed card.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlacedCard {
    id: u32,
    rect: Rect,
    close: Rect,
    icon: Option<Rect>,
    app: Option<Line>,
    summary: Option<Line>,
    body: Vec<Line>,
    buttons: Vec<Button>,
}

/// The whole placed stack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    /// Surface size in logical pixels; `(0, 0)` when there is nothing to show.
    pub size: (u32, u32),
    scale: u32,
    cards: Vec<PlacedCard>,
    /// The "+N more" line and its pill.
    more: Option<(Rect, Line)>,
}

/// Which part of a card the pointer is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// The card itself.
    Card(u32),
    /// Its close button.
    Close(u32),
    /// An action button.
    Action(u32, String),
}

impl Hit {
    /// The card's notification id.
    #[must_use]
    pub const fn id(&self) -> u32 {
        match self {
            Self::Card(id) | Self::Close(id) | Self::Action(id, _) => *id,
        }
    }
}

/// Text and scale inputs of a frame.
#[derive(Clone, Copy)]
pub struct Metrics<'a> {
    /// Font engine.
    pub text: &'a TextRenderer,
    /// Font size in buffer pixels.
    pub size_px: f32,
    /// Integer buffer scale.
    pub scale: u32,
}

impl Metrics<'_> {
    const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    /// A corner radius in buffer pixels.
    #[allow(clippy::cast_precision_loss)] // Small sizes.
    const fn radius(&self, logical: u32) -> f32 {
        self.px(logical) as f32
    }

    fn small(&self) -> f32 {
        self.size_px * 0.85
    }
}

/// Breaks `text` into at most `max_lines` lines no wider than `width`, the last one
/// ellipsized when text is left over. Words too long for a line are cut.
fn wrap(m: &Metrics<'_>, text: &str, width: u32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut rest = paragraph.trim();
        while !rest.is_empty() {
            if lines.len() == max_lines {
                if let Some(last) = lines.last_mut() {
                    // Wider than any line, so the ellipsis always shows.
                    let more = format!("{last} {}", "\u{2026}".repeat(2));
                    let cut = m.text.ellipsize(&more, m.size_px, width);
                    *last = if cut == more {
                        format!("{last}\u{2026}")
                    } else {
                        cut
                    };
                }
                return lines;
            }
            let fit = fitting_prefix(m, rest, width);
            let (line, tail) = rest.split_at(fit);
            lines.push(line.trim_end().to_owned());
            rest = tail.trim_start();
        }
    }
    lines
}

/// Bytes of `text` to put on one line: up to the last space that fits, else as many characters
/// as fit (at least one).
fn fitting_prefix(m: &Metrics<'_>, text: &str, width: u32) -> usize {
    let mut last_space = None;
    let mut last_char = 0;
    for (at, c) in text.char_indices() {
        let end = at.saturating_add(c.len_utf8());
        if c.is_whitespace() {
            last_space = Some(at);
            continue;
        }
        let fits = text
            .get(..end)
            .is_some_and(|prefix| m.text.measure(prefix, m.size_px) <= width);
        if !fits {
            let first = text.chars().next().map_or(0, char::len_utf8);
            return last_space.unwrap_or(last_char).max(first);
        }
        last_char = end;
    }
    text.len()
}

/// Places `view`'s cards. Cards that would make the stack taller than `max_height` logical
/// pixels are left out and counted in "+N more" (the newest is always shown).
#[must_use]
pub fn layout(view: &View, m: &Metrics<'_>, max_height: u32) -> Layout {
    if view.cards.is_empty() {
        return Layout::default();
    }
    let (gap, limit) = (m.px(GAP), m.px(max_height));
    let more_h = m.text.metrics(m.small()).height().saturating_add(m.px(8));
    let mut cards: Vec<PlacedCard> = Vec::new();
    let mut y = 0_u32;
    for card in &view.cards {
        let placed = place_card(card, m, y);
        let bottom = y.saturating_add(placed.rect.h);
        let reserve = gap.saturating_add(more_h);
        if !cards.is_empty() && bottom.saturating_add(reserve) > limit {
            break;
        }
        y = bottom.saturating_add(gap);
        cards.push(placed);
    }
    let hidden = view
        .more
        .saturating_add(view.cards.len().saturating_sub(cards.len()));
    let more = (hidden > 0).then(|| {
        let text = format!("+{hidden} more");
        let text_w = m.text.measure(&text, m.small());
        let w = text_w.saturating_add(m.px(BUTTON_PAD * 2));
        let rect = Rect {
            x: m.px(CARD_W).saturating_sub(w) / 2,
            y,
            w,
            h: more_h,
        };
        let line = Line {
            x: rect.x.saturating_add(m.px(BUTTON_PAD)),
            baseline: m.text.metrics(m.small()).centered_baseline(y, more_h),
            text,
        };
        (rect, line)
    });
    let height = if more.is_some() {
        y.saturating_add(more_h)
    } else {
        y.saturating_sub(gap)
    };
    Layout {
        size: (CARD_W, height.div_ceil(m.scale.max(1))),
        scale: m.scale.max(1),
        cards,
        more,
    }
}

/// Places one card with its top edge at `top`.
fn place_card(card: &Card, m: &Metrics<'_>, top: u32) -> PlacedCard {
    let c = &card.content;
    let pad = m.px(PAD);
    let width = m.px(CARD_W);
    let icon = c.icon.as_ref().map(|_| Rect {
        x: pad,
        y: top.saturating_add(pad),
        w: m.px(ICON),
        h: m.px(ICON),
    });
    let left = icon.map_or(pad, |r| r.x.saturating_add(r.w).saturating_add(pad));
    let text_w = width.saturating_sub(left).saturating_sub(pad);
    let head_w = text_w.saturating_sub(m.px(CLOSE).saturating_sub(pad / 2));
    let (row_h, small_h) = (
        m.text.metrics(m.size_px).height(),
        m.text.metrics(m.small()).height(),
    );
    let mut y = top.saturating_add(pad);

    // The app's name; the row exists even without one, for the close button.
    let app_text = m.text.ellipsize(&c.app_name, m.small(), head_w);
    let app = (!app_text.is_empty()).then(|| Line {
        x: left,
        baseline: y.saturating_add(m.text.metrics(m.small()).ascent),
        text: app_text,
    });
    y = y.saturating_add(small_h).saturating_add(m.px(ROW_GAP));

    let row = |y: &mut u32, text: String| {
        let line = Line {
            x: left,
            baseline: y.saturating_add(m.text.metrics(m.size_px).ascent),
            text,
        };
        *y = y.saturating_add(row_h);
        line
    };
    let summary_text = m.text.ellipsize(&c.summary, m.size_px, text_w);
    let summary = (!summary_text.is_empty()).then(|| row(&mut y, summary_text));
    let body: Vec<Line> = wrap(m, &c.body, text_w, BODY_LINES)
        .into_iter()
        .map(|text| row(&mut y, text))
        .collect();
    if let Some(r) = icon {
        y = y.max(r.y.saturating_add(r.h));
    }
    let buttons = if card.past {
        Vec::new()
    } else {
        place_buttons(card, m, left, text_w, &mut y)
    };
    let close = m.px(CLOSE);
    PlacedCard {
        id: card.id,
        rect: Rect {
            x: 0,
            y: top,
            w: width,
            h: y.saturating_add(pad).saturating_sub(top),
        },
        close: Rect {
            x: width.saturating_sub(close).saturating_sub(pad / 2),
            y: top.saturating_add(pad / 2),
            w: close,
            h: close,
        },
        icon,
        app,
        summary,
        body,
        buttons,
    }
}

/// Places the action buttons in one row sharing `width`, advancing `y` past it.
fn place_buttons(card: &Card, m: &Metrics<'_>, left: u32, width: u32, y: &mut u32) -> Vec<Button> {
    let actions: Vec<_> = card
        .content
        .actions
        .iter()
        .filter(|a| a.key != DEFAULT_ACTION && !a.label.is_empty())
        .collect();
    let Ok(count) = u32::try_from(actions.len()) else {
        return Vec::new();
    };
    if count == 0 {
        return Vec::new();
    }
    let gap = m.px(ROW_GAP);
    let metrics = m.text.metrics(m.size_px);
    let h = metrics.height().saturating_add(m.px(8));
    let share = width.saturating_sub(gap.saturating_mul(count - 1)) / count;
    let top = y.saturating_add(m.px(ROW_GAP * 2));
    *y = top.saturating_add(h);
    let mut x = left;
    actions
        .into_iter()
        .map(|a| {
            let pad = m.px(BUTTON_PAD);
            let inner = share.saturating_sub(pad.saturating_mul(2));
            let text = m.text.ellipsize(&a.label, m.size_px, inner);
            let text_w = m.text.measure(&text, m.size_px);
            let rect = Rect {
                x,
                y: top,
                w: share,
                h,
            };
            x = x.saturating_add(share).saturating_add(gap);
            Button {
                key: a.key.clone(),
                rect,
                label: Line {
                    x: rect.x.saturating_add(share.saturating_sub(text_w) / 2),
                    baseline: metrics.centered_baseline(top, h),
                    text,
                },
            }
        })
        .collect()
}

impl Layout {
    /// The card rectangles in logical surface coordinates: where the surface takes input.
    #[must_use]
    pub fn input_rects(&self) -> Vec<Rect> {
        let s = self.scale.max(1);
        self.cards
            .iter()
            .map(|c| Rect {
                x: c.rect.x / s,
                y: c.rect.y / s,
                w: c.rect.w / s,
                h: c.rect.h / s,
            })
            .collect()
    }

    /// What is at logical surface position `(x, y)`.
    #[must_use]
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let s = f64::from(self.scale.max(1));
        let (x, y) = (x * s, y * s);
        let card = self.cards.iter().find(|c| c.rect.contains(x, y))?;
        if card.close.contains(x, y) {
            return Some(Hit::Close(card.id));
        }
        Some(
            card.buttons
                .iter()
                .find(|b| b.rect.contains(x, y))
                .map_or(Hit::Card(card.id), |b| Hit::Action(card.id, b.key.clone())),
        )
    }
}

/// Draws the stack `laid_out` was computed for, highlighting `hovered`.
pub fn paint(
    canvas: &mut Canvas<'_>,
    laid_out: &Layout,
    view: &View,
    metrics: &Metrics<'_>,
    theme: &ResolvedTheme,
    hovered: Option<&Hit>,
) {
    let (width, height) = (canvas.width(), canvas.height());
    canvas.fill_rect(0, 0, width, height, Color32::TRANSPARENT);
    for (placed, card) in laid_out.cards.iter().zip(&view.cards) {
        paint_card(canvas, placed, card, metrics, theme);
        for button in &placed.buttons {
            let on = matches!(hovered, Some(Hit::Action(id, key)) if *id == placed.id && *key == button.key);
            paint_button(canvas, button, on, metrics, theme);
        }
        let on = matches!(hovered, Some(Hit::Close(id)) if *id == placed.id);
        let cross = if on { theme.urgent } else { theme.muted };
        paint_cross(canvas, placed.close, metrics.scale, cross);
    }
    if let Some((pill, line)) = &laid_out.more {
        fill(canvas, *pill, metrics.radius(RADIUS), theme.background);
        draw_line(canvas, line, metrics, metrics.small(), theme.muted);
    }
}

/// Fills `rect` with rounded corners.
fn fill(canvas: &mut Canvas<'_>, rect: Rect, radius: f32, color: Color32) {
    canvas.fill_rounded_rect(rect.x, rect.y, rect.w, rect.h, radius, color);
}

/// Draws one placed line of text.
fn draw_line(canvas: &mut Canvas<'_>, line: &Line, m: &Metrics<'_>, size: f32, color: Color32) {
    m.text
        .draw(canvas, line.x, line.baseline, &line.text, size, color);
}

/// Draws a card's surface, picture and texts.
fn paint_card(
    canvas: &mut Canvas<'_>,
    placed: &PlacedCard,
    card: &Card,
    m: &Metrics<'_>,
    theme: &ResolvedTheme,
) {
    let edge = if card.content.urgency == Urgency::Critical {
        theme.urgent
    } else if card.past || card.content.urgency == Urgency::Low {
        theme.muted
    } else {
        theme.accent
    };
    // The stripe is the edge colour showing left of the card's own surface.
    let stripe = m.px(STRIPE);
    let inner = Rect {
        x: placed.rect.x.saturating_add(stripe),
        w: placed.rect.w.saturating_sub(stripe),
        ..placed.rect
    };
    fill(canvas, placed.rect, m.radius(RADIUS), edge);
    fill(canvas, inner, m.radius(RADIUS), theme.panel_surface());

    if let (Some(at), Some(icon)) = (placed.icon, &card.content.icon) {
        let icon = scale_to_fit(icon, at.w);
        canvas.blit_premultiplied(at.x, at.y, icon.width(), icon.height(), icon.pixels());
    }
    if let Some(line) = &placed.app {
        draw_line(canvas, line, m, m.small(), theme.muted);
    }
    if let Some(line) = &placed.summary {
        draw_line(canvas, line, m, m.size_px, summary_color(card, theme));
    }
    for line in &placed.body {
        draw_line(canvas, line, m, m.size_px, theme.foreground);
    }
}

/// Draws an action button, inverted while the pointer is on it.
fn paint_button(
    canvas: &mut Canvas<'_>,
    button: &Button,
    hovered: bool,
    m: &Metrics<'_>,
    theme: &ResolvedTheme,
) {
    let (surface, ink) = if hovered {
        (theme.accent, theme.background)
    } else {
        (theme.background, theme.accent)
    };
    fill(canvas, button.rect, m.radius(6), surface);
    draw_line(canvas, &button.label, m, m.size_px, ink);
}

/// Summary colour: urgent for critical cards, else the normal text colour.
fn summary_color(card: &Card, theme: &ResolvedTheme) -> Color32 {
    if card.content.urgency == Urgency::Critical {
        theme.urgent
    } else {
        theme.foreground
    }
}

/// An "×" in the middle third of `r`.
fn paint_cross(canvas: &mut Canvas<'_>, r: Rect, scale: u32, color: Color32) {
    let len = r.w / 3;
    let (x0, y0) = (r.x.saturating_add(len), r.y.saturating_add(len));
    for i in 0..=len {
        for thick in 0..=scale {
            let y = i64::from(y0.saturating_add(i));
            let falling = x0.saturating_add(i).saturating_add(thick);
            let rising = x0
                .saturating_add(len)
                .saturating_sub(i)
                .saturating_add(thick);
            canvas.blend(i64::from(falling), y, color, 255);
            canvas.blend(i64::from(rising), y, color, 255);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::notify::center::{Action, Content};
    use crate::text::test_renderer;
    use crate::tray::icon::IconImage;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const TEAL: Color32 = Color32::from_rgb(1, 160, 170);

    fn card(id: u32, content: Content) -> Card {
        Card {
            id,
            content: Arc::new(content),
            past: false,
        }
    }

    fn full_content() -> Option<Content> {
        let bgra = [TEAL.b(), TEAL.g(), TEAL.r(), 255].repeat(16);
        Some(Content {
            app_name: "Discord".to_owned(),
            summary: "New message".to_owned(),
            body: "Are you around later tonight for a game or two".to_owned(),
            icon: Some(Arc::new(IconImage::new(4, 4, bgra)?)),
            actions: ["default", "reply", "mute"]
                .map(|k| Action {
                    key: k.to_owned(),
                    label: k.to_owned(),
                })
                .to_vec(),
            ..Content::default()
        })
    }

    struct Frame {
        pixels: Vec<u8>,
        w: u32,
        h: u32,
    }

    impl Frame {
        fn at(&mut self, x: u32, y: u32) -> Option<[u8; 4]> {
            Canvas::new(&mut self.pixels, self.w, self.h).pixel(x, y)
        }

        fn count(&self, c: Color32, r: Rect) -> usize {
            let want = [c.b(), c.g(), c.r(), c.a()];
            let row = usize::try_from(self.w).unwrap_or(1);
            let inside = |i: usize| {
                let (x, y) = (i % row, i / row);
                let point = |v: usize| u32::try_from(v).map_or(-1.0, f64::from);
                r.contains(point(x), point(y))
            };
            let pixels = self.pixels.as_chunks::<4>().0.iter().enumerate();
            pixels.filter(|(i, p)| **p == want && inside(*i)).count()
        }
    }

    fn bgra(c: Color32) -> [u8; 4] {
        [c.b(), c.g(), c.r(), c.a()]
    }

    fn theme() -> ResolvedTheme {
        ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default())
    }

    fn render(view: &View, m: &Metrics<'_>, hovered: Option<&Hit>) -> (Layout, Frame) {
        let l = layout(view, m, 2000);
        let (w, h) = (l.size.0 * m.scale, l.size.1 * m.scale);
        let mut pixels = vec![0x55; usize::try_from(w * h * 4).unwrap_or(0)];
        let mut canvas = Canvas::new(&mut pixels, w, h);
        paint(&mut canvas, &l, view, m, &theme(), hovered);
        (l, Frame { pixels, w, h })
    }

    #[test]
    fn a_card_shows_icon_texts_buttons_and_stripe() -> TestResult {
        let text = test_renderer()?;
        let theme = theme();
        let view = View {
            cards: vec![card(7, full_content().ok_or("icon")?)],
            more: 0,
        };
        for scale in [1_u32, 2] {
            let m = Metrics {
                text: &text,
                size_px: 15.0 * if scale == 2 { 2.0 } else { 1.0 },
                scale,
            };
            let (l, mut f) = render(&view, &m, None);
            assert_eq!(l.size.0, CARD_W);
            let placed = l.cards.first().ok_or("card")?;
            assert_eq!(placed.rect.h.div_ceil(scale), l.size.1);
            let mid = f.h / 2;
            assert_eq!(f.at(0, 0), Some([0; 4]), "rounded corner is transparent");
            assert_eq!(f.at(scale, mid), Some(bgra(theme.accent)), "stripe");
            assert_eq!(f.at(6 * scale, mid), Some(bgra(theme.panel_surface())));
            let icon = placed.icon.ok_or("icon placed")?;
            assert_eq!((icon.x, icon.w), (PAD * scale, ICON * scale));
            assert_eq!(f.count(TEAL, icon), usize::try_from(icon.w * icon.h)?);
            assert_eq!(f.count(TEAL, placed.rect), f.count(TEAL, icon));

            let row = |baseline: u32| Rect {
                x: icon.x + icon.w,
                y: baseline - 8 * scale,
                w: 200 * scale,
                h: 8 * scale,
            };
            let app = placed.app.as_ref().ok_or("app name")?;
            assert!(f.count(theme.muted, row(app.baseline)) > 0);
            let summary = placed.summary.as_ref().ok_or("summary")?;
            assert!(f.count(theme.foreground, row(summary.baseline)) > 0);
            assert!(placed.body.len() >= 2, "wrapped: {:?}", placed.body);
            for line in &placed.body {
                assert!(
                    f.count(theme.foreground, row(line.baseline)) > 0,
                    "{line:?}"
                );
            }
            // The default action is the card, not a button.
            let keys: Vec<_> = placed.buttons.iter().map(|b| b.key.as_str()).collect();
            assert_eq!(keys, vec!["reply", "mute"]);
            let reply = placed.buttons.first().ok_or("button")?.rect;
            assert_eq!(
                f.at(reply.x + reply.w / 2, reply.y + scale),
                Some(bgra(theme.background))
            );
            assert!(f.count(theme.accent, reply) > 0, "label");
            assert!(f.count(theme.muted, placed.close) > 0, "close cross");
            let hover = Hit::Action(7, "reply".to_owned());
            let (_, mut f) = render(&view, &m, Some(&hover));
            assert_eq!(
                f.at(reply.x + reply.w / 2, reply.y + scale),
                Some(bgra(theme.accent))
            );
        }
        Ok(())
    }

    #[test]
    fn urgency_and_history_change_the_stripe() -> TestResult {
        let text = test_renderer()?;
        let theme = theme();
        let m = Metrics {
            text: &text,
            size_px: 15.0,
            scale: 1,
        };
        for (urgency, past, want) in [
            (Urgency::Critical, false, theme.urgent),
            (Urgency::Normal, false, theme.accent),
            (Urgency::Low, false, theme.muted),
            (Urgency::Normal, true, theme.muted),
        ] {
            let content = Content {
                urgency,
                ..full_content().ok_or("icon")?
            };
            let one = Card {
                past,
                ..card(1, content)
            };
            let view = View {
                cards: vec![one],
                more: 0,
            };
            let (l, mut f) = render(&view, &m, None);
            assert_eq!(f.at(1, f.h / 2), Some(bgra(want)), "{urgency:?} {past}");
            let buttons = l.cards.first().map(|c| c.buttons.len());
            assert_eq!(buttons, Some(if past { 0 } else { 2 }));
        }
        Ok(())
    }

    #[test]
    fn hits_and_input_cover_exactly_the_cards() -> TestResult {
        let text = test_renderer()?;
        let view = View {
            cards: vec![
                card(9, full_content().ok_or("icon")?),
                card(
                    4,
                    Content {
                        summary: "short".to_owned(),
                        ..Content::default()
                    },
                ),
            ],
            more: 3,
        };
        let m = Metrics {
            text: &text,
            size_px: 30.0,
            scale: 2,
        };
        let l = layout(&view, &m, 2000);
        let rects = l.input_rects();
        let [first, second] = rects.as_slice() else {
            return Err(format!("two cards, got {rects:?}").into());
        };
        assert_eq!((first.x, first.y, first.w), (0, 0, CARD_W));
        assert_eq!(second.y, first.h + GAP, "gap between them");
        let (x, below_first) = (20.0, f64::from(first.h));
        assert_eq!(l.hit(x, below_first - 0.5), Some(Hit::Card(9)));
        assert_eq!(l.hit(x, below_first + 1.0), None, "the gap is not a card");
        assert_eq!(l.hit(x, f64::from(second.y)), Some(Hit::Card(4)));
        let more_y = f64::from(l.size.1) - 2.0;
        assert_eq!(l.hit(f64::from(CARD_W) / 2.0, more_y), None, "+3 more");
        assert_eq!(
            l.more.as_ref().map(|(_, t)| t.text.as_str()),
            Some("+3 more")
        );

        let close = f64::from(CARD_W - PAD / 2 - CLOSE / 2);
        assert_eq!(l.hit(close, 18.0), Some(Hit::Close(9)));
        assert_eq!(
            l.hit(close, f64::from(second.y) + 18.0),
            Some(Hit::Close(4))
        );
        let mute = l
            .cards
            .first()
            .and_then(|c| c.buttons.get(1))
            .ok_or("mute")?
            .rect;
        let at = l.hit(f64::from(mute.x) / 2.0 + 1.0, f64::from(mute.y) / 2.0 + 1.0);
        assert_eq!(at, Some(Hit::Action(9, "mute".to_owned())));
        assert_eq!(l.hit(-1.0, 5.0), None);
        assert_eq!(l.hit(f64::NAN, 5.0), None);
        Ok(())
    }

    #[test]
    fn long_text_is_wrapped_within_the_card_and_cut() -> TestResult {
        let text = test_renderer()?;
        let m = Metrics {
            text: &text,
            size_px: 15.0,
            scale: 1,
        };
        let width = CARD_W - 2 * PAD;
        for body in [
            "word ".repeat(400),
            "x".repeat(2000),
            "line\n".repeat(30),
            format!("short {}", "y".repeat(300)),
        ] {
            let lines = wrap(&m, &body, width, BODY_LINES);
            assert_eq!(lines.len(), BODY_LINES, "{body:.20}");
            for l in &lines {
                assert!(!l.is_empty() && text.measure(l, 15.0) <= width, "{l:?}");
            }
            assert!(lines.last().is_some_and(|l| l.ends_with('\u{2026}')));
        }
        assert_eq!(
            wrap(&m, "one\n\n two  \nthree", width, 4),
            vec!["one", "two", "three"]
        );
        assert_eq!(wrap(&m, "", width, 4), Vec::<String>::new());
        // No width at all still ends, one character per line.
        assert_eq!(wrap(&m, "abcdef", 0, 2).len(), 2);
        // Hostile labels and summaries stay inside too.
        let c = Content {
            app_name: "A".repeat(60),
            summary: "S".repeat(200),
            body: "b".repeat(1000),
            actions: (0..4)
                .map(|i| Action {
                    key: format!("k{i}"),
                    label: "L".repeat(40),
                })
                .collect(),
            ..Content::default()
        };
        let l = layout(
            &View {
                cards: vec![card(1, c)],
                more: 0,
            },
            &m,
            2000,
        );
        let placed = l.cards.first().ok_or("card")?;
        let right = |line: &Line, size: f32| line.x + text.measure(&line.text, size);
        let app = placed.app.as_ref().ok_or("app")?;
        assert!(right(app, m.small()) <= placed.close.x);
        assert!(
            placed
                .summary
                .as_ref()
                .is_some_and(|s| right(s, 15.0) <= CARD_W - PAD)
        );
        assert_eq!(placed.buttons.len(), 4);
        for b in &placed.buttons {
            assert!(b.rect.x + b.rect.w <= CARD_W - PAD);
            assert!(b.label.x >= b.rect.x && right(&b.label, 15.0) <= b.rect.x + b.rect.w);
        }
        Ok(())
    }

    #[test]
    fn a_short_screen_shows_fewer_cards_and_counts_the_rest() -> TestResult {
        let text = test_renderer()?;
        let m = Metrics {
            text: &text,
            size_px: 15.0,
            scale: 1,
        };
        let one = full_content().ok_or("icon")?;
        let view = View {
            cards: (1..=5).map(|id| card(id, one.clone())).collect(),
            more: 2,
        };
        let l = layout(&view, &m, 300);
        assert!(l.size.1 <= 300, "{:?}", l.size);
        let shown = l.cards.len();
        assert!((1..5).contains(&shown));
        let want = format!("+{} more", 2 + 5 - shown);
        assert_eq!(l.more.map(|(_, t)| t.text), Some(want));
        assert_eq!(layout(&view, &m, 0).cards.len(), 1, "always the newest");
        assert_eq!(layout(&View::default(), &m, 300), Layout::default());
        Ok(())
    }
}
