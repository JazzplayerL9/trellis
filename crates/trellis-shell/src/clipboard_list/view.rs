//! Sizes and drawing. All lengths are buffer pixels.

use egui::Color32;
use trellis_proto::clipboard_list::{ListEntry, ListKind, ListPicture};

use super::model::Model;
use crate::canvas::Canvas;
use crate::key_sheet::view::{Panel, wrap};
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// The most lines of text the list is high.
const MAX_LINES: u32 = 14;
/// A panel with few entries is this high, so that the sentence for none fits.
const MIN_LINES: u32 = 3;
/// A picture is as high as this many lines.
const PICTURE_LINES: u32 = 3;
/// Width of the panel in characters of the fixed-width font.
const WIDTH: &str = "0123456789012345678901234567890123456789012345678901234567890123456789";
/// What the keys do, below the list.
const HINT: &str = "Enter takes · Delete drops one";
/// The button.
const CLEAR: &str = "Clear all";

/// The two fonts: the user's for the frame, a fixed-width one for the entries.
#[derive(Debug, Clone, Copy)]
pub struct Fonts<'a> {
    /// The user's.
    pub text: &'a TextRenderer,
    /// The fixed-width one.
    pub mono: &'a TextRenderer,
}

/// The screen the panel is on, in pixels, and where the pointer was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// Width and height.
    pub size: (u32, u32),
    /// Pixels per logical pixel.
    pub scale: u32,
    /// Where the panel is to open.
    pub pointer: (u32, u32),
}

/// What is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// Nothing of the window.
    Outside,
    /// The panel, but nothing to click.
    Panel,
    /// The entry with this number.
    Entry(u64),
    /// The button that drops all.
    Clear,
}

/// The list as it is on screen.
#[derive(Debug, Clone)]
pub struct View {
    /// The panel. It keeps its size while the list is filtered.
    pub panel: Panel,
    px: f32,
    scale: u32,
    border: u32,
    pad: u32,
    row: u32,
    /// Height of the list between the header and the hint.
    room: u32,
    /// The first entry shown.
    first: usize,
    /// What can be clicked, as it was drawn last. A click is meant for that: a copy made since
    /// then has moved the entries, and the user has not seen it yet.
    drawn: Vec<(Panel, Hit)>,
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn lines_of(entry: &ListEntry) -> u32 {
    if entry.kind == ListKind::Picture {
        PICTURE_LINES
    } else {
        1
    }
}

impl View {
    /// Lays the panel out for all entries of `model`, with `border` logical pixels around it.
    #[must_use]
    pub fn new(
        screen: Screen,
        border: u32,
        theme: &ResolvedTheme,
        fonts: Fonts<'_>,
        model: &Model,
    ) -> Self {
        let px = font_px(theme.font_size_pt(), screen.scale);
        let border = border.saturating_mul(screen.scale);
        let high = |font: &TextRenderer| font.metrics(px).height();
        let row = (high(fonts.text).max(high(fonts.mono)).saturating_mul(5) / 4).max(1);
        let pad = row / 2;
        let frame = border.saturating_add(pad).saturating_mul(2);
        let margin = row.min(screen.size.0 / 16).min(screen.size.1 / 16);
        let fits = |length: u32| length.saturating_sub(margin.saturating_mul(2));
        let w = fonts
            .mono
            .measure(WIDTH, px)
            .saturating_add(frame)
            .min(fits(screen.size.0));
        // The header above and the hint below, with half a row between.
        let chrome = frame.saturating_add(row.saturating_mul(3));
        let lines = model
            .entries()
            .iter()
            .map(lines_of)
            .fold(0, u32::saturating_add);
        let room = row
            .saturating_mul(lines.clamp(MIN_LINES, MAX_LINES))
            .min(fits(screen.size.1).saturating_sub(chrome));
        let h = room.saturating_add(chrome).min(fits(screen.size.1));
        // At the pointer, and as far from the edges as the margin.
        let place = |pointer: u32, length: u32, side: u32| {
            let last = side.saturating_sub(length).saturating_sub(margin);
            pointer.min(last).max(margin.min(last))
        };
        let panel = Panel {
            x: place(screen.pointer.0, w, screen.size.0),
            y: place(screen.pointer.1, h, screen.size.1),
            w,
            h,
        };
        let mut view = Self {
            panel,
            px,
            scale: screen.scale,
            border,
            pad,
            row,
            room,
            first: 0,
            drawn: Vec::new(),
        };
        view.follow(model);
        view
    }

    /// Scrolls so that the entry the user is on is on screen.
    pub fn follow(&mut self, model: &Model) {
        let heights: Vec<u32> = model
            .shown()
            .map(|entry| lines_of(entry).saturating_mul(self.row))
            .collect();
        let at = model.at().unwrap_or(0);
        let from = |first: usize, to: usize| {
            let part = heights.get(first..to).unwrap_or_default();
            part.iter().copied().fold(0, u32::saturating_add)
        };
        self.first = self.first.min(at);
        while self.first < at && from(self.first, at.saturating_add(1)) > self.room {
            self.first = self.first.saturating_add(1);
        }
        // Nothing empty below the last one while there is more above.
        while self.first > 0 && from(self.first.saturating_sub(1), heights.len()) <= self.room {
            self.first = self.first.saturating_sub(1);
        }
    }

    /// How many entries a page is.
    #[must_use]
    pub fn page(&self) -> usize {
        usize::try_from(self.room / self.row)
            .unwrap_or(1)
            .max(2)
            .saturating_sub(1)
    }

    /// The entries on screen: their place, top edge and height.
    fn rows<'m>(&self, model: &'m Model) -> Vec<(usize, u32, u32, &'m ListEntry)> {
        let list_top = self.list_top();
        let end = list_top.saturating_add(self.room);
        let mut top = list_top;
        let mut rows = Vec::new();
        for (place, entry) in model.shown().enumerate().skip(self.first) {
            let height = lines_of(entry).saturating_mul(self.row);
            // One that fits in part only is left out, unless it is alone.
            if top.saturating_add(height) > end && !rows.is_empty() || top >= end {
                break;
            }
            rows.push((place, top, height.min(end.saturating_sub(top)), entry));
            top = top.saturating_add(height);
        }
        rows
    }

    const fn inner(&self) -> Panel {
        Panel {
            x: self.panel.x.saturating_add(self.border),
            y: self.panel.y.saturating_add(self.border),
            w: self.panel.w.saturating_sub(self.border.saturating_mul(2)),
            h: self.panel.h.saturating_sub(self.border.saturating_mul(2)),
        }
    }

    const fn list_top(&self) -> u32 {
        self.inner()
            .y
            .saturating_add(self.pad)
            .saturating_add(self.row)
            .saturating_add(self.row / 2)
    }

    const fn hint_top(&self) -> u32 {
        self.list_top()
            .saturating_add(self.room)
            .saturating_add(self.row / 2)
    }

    /// The button that drops all.
    fn button(&self, text: &TextRenderer) -> Panel {
        let inner = self.inner();
        let w = text
            .measure(CLEAR, self.px)
            .saturating_add(self.pad.saturating_mul(2))
            .min(inner.w);
        let right = inner.x.saturating_add(inner.w).saturating_sub(self.pad);
        Panel {
            x: right.saturating_sub(w),
            y: self.hint_top(),
            w,
            h: self.row,
        }
    }

    /// What was drawn at this point.
    #[must_use]
    pub fn hit(&self, at: (f64, f64)) -> Hit {
        if !self.panel.contains(at) {
            return Hit::Outside;
        }
        self.drawn
            .iter()
            .find(|(place, _)| place.contains(at))
            .map_or(Hit::Panel, |(_, hit)| *hit)
    }

    /// Draws over all of `pixels` (`Argb8888`, `size` in pixels): the panel, and nothing around
    /// it.
    pub fn draw(
        &mut self,
        pixels: &mut [u8],
        size: (u32, u32),
        theme: &ResolvedTheme,
        fonts: Fonts<'_>,
        model: &Model,
    ) {
        self.drawn.clear();
        let mut canvas = Canvas::new(pixels, size.0, size.1);
        canvas.fill_rect(0, 0, size.0, size.1, Color32::TRANSPARENT);
        let (panel, inner) = (self.panel, self.inner());
        canvas.fill_rect(panel.x, panel.y, panel.w, panel.h, theme.accent);
        canvas.fill_rect(inner.x, inner.y, inner.w, inner.h, theme.background);
        let left = inner.x.saturating_add(self.pad);
        let room = inner.w.saturating_sub(self.pad.saturating_mul(2));
        let mut pen = Pen {
            canvas: &mut canvas,
            px: self.px,
            row: self.row,
        };

        let top = inner.y.saturating_add(self.pad);
        pen.write(fonts.text, (left, top), "Clipboard", room, theme.accent);
        let typed_at = fonts
            .text
            .measure("Clipboard", self.px)
            .saturating_add(self.row);
        let (typed, color) = match model.filter() {
            "" => ("Type to search".to_owned(), theme.muted),
            typed => (format!("{typed}▏"), theme.foreground),
        };
        if !model.entries().is_empty() {
            let at = (left.saturating_add(typed_at), top);
            pen.write(fonts.text, at, &typed, room.saturating_sub(typed_at), color);
        }

        if let Some(sentence) = model.sentence() {
            let lines = wrap(sentence, room, self.px, fonts.text);
            let fit = usize::try_from(self.room / self.row).unwrap_or(0);
            for (index, line) in lines.iter().take(fit).enumerate() {
                let y = self
                    .list_top()
                    .saturating_add(self.row.saturating_mul(count(index)));
                pen.write(fonts.text, (left, y), line, room, theme.foreground);
            }
        }
        for (place, y, height, entry) in self.rows(model) {
            let row = Panel {
                y,
                h: height,
                ..inner
            };
            self.drawn.push((row, Hit::Entry(entry.id)));
            let picked = model.at() == Some(place);
            if picked {
                pen.canvas
                    .fill_rect(inner.x, y, inner.w, height, theme.accent);
            }
            self.draw_entry(
                &mut pen,
                (left, y),
                (room, height),
                entry,
                picked,
                theme,
                fonts,
                model,
            );
        }

        if model.clear().is_some() {
            let button = self.button(fonts.text);
            self.drawn.push((button, Hit::Clear));
            let hint = room.saturating_sub(button.w.saturating_add(self.pad));
            pen.write(fonts.text, (left, button.y), HINT, hint, theme.muted);
            pen.outline(button, self.scale.max(1), theme.muted);
            let words = button.w.saturating_sub(self.pad.saturating_mul(2));
            let at = (button.x.saturating_add(self.pad), button.y);
            pen.write(fonts.text, at, CLEAR, words, theme.foreground);
        } else {
            let at = (left, self.hint_top());
            pen.write(fonts.text, at, "Escape closes", room, theme.muted);
        }
        self.draw_scroll_bar(pen.canvas, model, theme);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_entry(
        &self,
        pen: &mut Pen<'_, '_>,
        (mut x, y): (u32, u32),
        (mut room, height): (u32, u32),
        entry: &ListEntry,
        picked: bool,
        theme: &ResolvedTheme,
        fonts: Fonts<'_>,
        model: &Model,
    ) {
        let (color, faint) = if picked {
            (theme.background, theme.background)
        } else {
            (theme.foreground, theme.muted)
        };
        if let Some(picture) = model.picture(entry.id) {
            let gap = (self.row / 8).max(1);
            let most = (room / 2, height.saturating_sub(gap.saturating_mul(2)));
            let (w, h, pixels) = scaled(picture, most);
            let top = y.saturating_add(height.saturating_sub(h) / 2);
            pen.canvas.blit_premultiplied(x, top, w, h, &pixels);
            let used = w.saturating_add(self.pad);
            x = x.saturating_add(used);
            room = room.saturating_sub(used);
        }
        let badge = match (entry.kind, entry.lines) {
            (ListKind::Files, _) => "files".to_owned(),
            (ListKind::Text, lines) if lines > 1 => format!("{lines} lines"),
            _ => String::new(),
        };
        // In the middle of a picture's height.
        let y = y.saturating_add(height.saturating_sub(self.row) / 2);
        if !badge.is_empty() {
            let w = fonts.text.measure(&badge, self.px);
            if w < room / 2 {
                let at = (x.saturating_add(room.saturating_sub(w)), y);
                pen.write(fonts.text, at, &badge, w, faint);
                room = room.saturating_sub(w.saturating_add(self.pad));
            }
        }
        pen.write(fonts.mono, (x, y), &entry.text, room, color);
    }

    /// A bar at the right edge that says how much of the list is on screen, if not all is.
    fn draw_scroll_bar(&self, canvas: &mut Canvas<'_>, model: &Model, theme: &ResolvedTheme) {
        let all = count(model.shown().count());
        let visible = count(self.rows(model).len());
        if all <= visible {
            return;
        }
        let (inner, width) = (self.inner(), self.scale.saturating_mul(3));
        let right = inner.x.saturating_add(inner.w);
        canvas.fill_rect(
            right.saturating_sub(width.saturating_mul(3) / 2),
            self.list_top()
                .saturating_add(self.room.saturating_mul(count(self.first)) / all),
            width,
            (self.room.saturating_mul(visible) / all).max(width),
            theme.muted,
        );
    }
}

/// Writes lines of text onto a canvas.
struct Pen<'c, 'p> {
    canvas: &'c mut Canvas<'p>,
    px: f32,
    row: u32,
}

impl Pen<'_, '_> {
    /// Writes `words` into the row with its top left corner `at`, cut to `room`.
    fn write(
        &mut self,
        font: &TextRenderer,
        at: (u32, u32),
        words: &str,
        room: u32,
        color: Color32,
    ) {
        let baseline = font.metrics(self.px).centered_baseline(at.1, self.row);
        let words = font.ellipsize(words, self.px, room);
        font.draw(self.canvas, at.0, baseline, &words, self.px, color);
    }

    fn outline(&mut self, panel: Panel, width: u32, color: Color32) {
        let (right, bottom) = (
            panel.x.saturating_add(panel.w).saturating_sub(width),
            panel.y.saturating_add(panel.h).saturating_sub(width),
        );
        for (x, y, w, h) in [
            (panel.x, panel.y, panel.w, width),
            (panel.x, bottom, panel.w, width),
            (panel.x, panel.y, width, panel.h),
            (right, panel.y, width, panel.h),
        ] {
            self.canvas.fill_rect(x, y, w, h, color);
        }
    }
}

/// `picture` in at most `most` pixels, in its own proportion and never larger: width, height
/// and pixels.
fn scaled(picture: &ListPicture, most: (u32, u32)) -> (u32, u32, Vec<u8>) {
    let (from_w, from_h) = (picture.width.max(1), picture.height.max(1));
    let (mut w, mut h) = (from_w, from_h);
    if w > most.0 {
        h = h.saturating_mul(most.0) / w;
        w = most.0;
    }
    if h > most.1 {
        w = from_w.saturating_mul(most.1) / from_h;
        h = most.1;
    }
    let (w, h) = (w.max(1), h.max(1));
    let mut pixels = Vec::new();
    for y in 0..h {
        for x in 0..w {
            // The mean of all pixels that fall into this one.
            let part = |at: u32, from: u32, to: u32| {
                let start = at.saturating_mul(from) / to;
                let end = at.saturating_add(1).saturating_mul(from) / to;
                start..end.max(start.saturating_add(1)).min(from)
            };
            let mut sum = [0_u32; 4];
            let mut many = 0_u32;
            for from_y in part(y, from_h, h) {
                for from_x in part(x, from_w, w) {
                    let at = from_y.saturating_mul(from_w).saturating_add(from_x);
                    let at = usize::try_from(at).unwrap_or(usize::MAX).saturating_mul(4);
                    let pixel = picture.bgra.get(at..at.saturating_add(4));
                    for (total, part) in sum.iter_mut().zip(pixel.unwrap_or_default()) {
                        *total = total.saturating_add(u32::from(*part));
                    }
                    many = many.saturating_add(1);
                }
            }
            pixels.extend(sum.map(|total| u8::try_from(total / many.max(1)).unwrap_or(u8::MAX)));
        }
    }
    (w, h, pixels)
}

#[cfg(test)]
mod tests {
    use trellis_proto::TrellisConfig;
    use trellis_proto::clipboard_list::ToWindow;

    use super::super::model::tests::{entry, list};
    use super::*;

    fn theme() -> ResolvedTheme {
        ResolvedTheme::from_config(&TrellisConfig::default().theme)
    }

    fn view(size: (u32, u32), pointer: (u32, u32), model: &Model) -> View {
        let text = TextRenderer::pixel_fallback();
        let fonts = Fonts {
            text: &text,
            mono: &text,
        };
        let screen = Screen {
            size,
            scale: 1,
            pointer,
        };
        View::new(screen, 2, &theme(), fonts, model)
    }

    fn many(count: usize) -> Model {
        let texts: Vec<String> = (0..count).map(|index| format!("copy {index}")).collect();
        list(&texts.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn places(view: &View, model: &Model) -> Vec<usize> {
        view.rows(model).into_iter().map(|row| row.0).collect()
    }

    #[test]
    fn it_opens_at_the_pointer_and_is_whole_on_every_screen() {
        let model = many(40);
        let there = view((1920, 1080), (300, 200), &model).panel;
        assert_eq!((there.x, there.y), (300, 200));
        for size in [(1920, 1080), (640, 480), (200, 100), (30, 20), (1, 1)] {
            for pointer in [(0, 0), (size.0, size.1), (u32::MAX, u32::MAX)] {
                let panel = view(size, pointer, &model).panel;
                assert!(
                    panel.x + panel.w <= size.0 && panel.y + panel.h <= size.1,
                    "{size:?} {pointer:?} {panel:?}"
                );
            }
        }
    }

    #[test]
    fn the_entry_the_user_is_on_is_always_on_screen() {
        let mut model = many(40);
        let mut view = view((1280, 720), (0, 0), &model);
        assert_eq!(places(&view, &model).first(), Some(&0));
        let per_screen = places(&view, &model).len();
        assert!(per_screen > 5 && per_screen < 40, "{per_screen}");
        for place in [0, 20, 39, 38, 10, 0] {
            model.go_to(place);
            view.follow(&model);
            let shown = places(&view, &model);
            assert!(shown.contains(&place), "{place}: {shown:?}");
            assert_eq!(shown.len(), per_screen, "no gap at the end");
        }
        // Few matches start at the top.
        model.go_to(39);
        view.follow(&model);
        model.insert("39");
        view.follow(&model);
        assert_eq!(places(&view, &model), [0]);
    }

    fn draw(view: &mut View, model: &Model) {
        let text = TextRenderer::pixel_fallback();
        let fonts = Fonts {
            text: &text,
            mono: &text,
        };
        let mut pixels = vec![0_u8; 1280 * 720 * 4];
        view.draw(&mut pixels, (1280, 720), &theme(), fonts, model);
    }

    #[test]
    fn clicks_hit_what_is_drawn_there() {
        let model = list(&["a", "b", "c"]);
        let mut view = view((1280, 720), (100, 100), &model);
        let hit = |view: &View, x: u32, y: u32| view.hit((f64::from(x), f64::from(y)));
        let row = view.rows(&model).first().map_or(0, |row| row.1);
        assert_eq!(hit(&view, 150, row), Hit::Panel, "nothing is drawn yet");
        draw(&mut view, &model);
        let rows = view.rows(&model);
        assert_eq!(rows.len(), 3);
        for (_, y, height, entry) in rows {
            assert_eq!(hit(&view, 150, y), Hit::Entry(entry.id));
            assert_eq!(hit(&view, 150, y + height - 1), Hit::Entry(entry.id));
        }
        assert_eq!(hit(&view, 150, 103), Hit::Panel);
        assert_eq!(hit(&view, 99, 150), Hit::Outside);
        let button = view.button(&TextRenderer::pixel_fallback());
        assert_eq!(hit(&view, button.x, button.y), Hit::Clear);
        assert_eq!(hit(&view, button.x - 1, button.y), Hit::Panel);
        draw(&mut view, &list(&[]));
        assert_eq!(
            hit(&view, button.x, button.y),
            Hit::Panel,
            "nothing to clear"
        );
    }

    #[test]
    fn a_click_takes_the_entry_that_was_seen_there_and_not_a_newer_one() {
        let mut model = list(&["a", "b"]);
        let mut view = view((1280, 720), (100, 100), &model);
        draw(&mut view, &model);
        let top = view.rows(&model).first().map_or(0, |row| row.1);
        // A program copies, and the click comes before the next frame.
        model.hear(ToWindow::Entries {
            entries: vec![entry(9, "new"), entry(1, "a"), entry(2, "b")],
            at: Some(2),
        });
        view.follow(&model);
        assert_eq!(view.hit((150.0, f64::from(top))), Hit::Entry(1));
        draw(&mut view, &model);
        assert_eq!(view.hit((150.0, f64::from(top))), Hit::Entry(9));
    }

    #[test]
    fn a_picture_is_higher_than_a_line_and_scaled_into_its_row() {
        let mut model = Model::default();
        let mut picture = entry(1, "PNG picture, 1 KiB");
        picture.kind = ListKind::Picture;
        model.hear(ToWindow::Entries {
            entries: vec![picture, entry(2, "a")],
            at: Some(2),
        });
        let view = view((1280, 720), (0, 0), &model);
        let heights: Vec<u32> = view.rows(&model).into_iter().map(|row| row.2).collect();
        assert_eq!(heights, [view.row * 3, view.row]);

        let picture = ListPicture {
            id: 1,
            width: 4,
            height: 2,
            bgra: [[0, 0, 0, 0], [8, 8, 8, 8]].concat().repeat(4),
        };
        assert_eq!(scaled(&picture, (100, 100)).2, picture.bgra);
        assert_eq!(scaled(&picture, (2, 100)), (2, 1, vec![4; 8]));
        assert_eq!(scaled(&picture, (100, 1)), (2, 1, vec![4; 8]));
        assert_eq!(scaled(&picture, (0, 0)), (1, 1, vec![4; 4]));
    }

    #[test]
    fn the_screen_around_the_panel_stays_clear() -> Result<(), &'static str> {
        let model = list(&["a", "b"]);
        let mut view = view((1280, 720), (100, 100), &model);
        let text = TextRenderer::pixel_fallback();
        let fonts = Fonts {
            text: &text,
            mono: &text,
        };
        let mut pixels = vec![7_u8; 1280 * 720 * 4];
        view.draw(&mut pixels, (1280, 720), &theme(), fonts, &model);
        let canvas = Canvas::new(&mut pixels, 1280, 720);
        assert_eq!(canvas.pixel(99, 100), Some([0; 4]));
        assert_eq!(canvas.pixel(100, 100).ok_or("no border")?[3], 255);
        Ok(())
    }
}
