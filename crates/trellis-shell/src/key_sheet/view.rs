//! Columns, sizes and drawing. All lengths are buffer pixels.

use egui::Color32;
use trellis_proto::key_sheet::SheetGroup;

use super::model::Model;
use crate::canvas::Canvas;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// The most columns; more are hard to read across.
const MAX_COLUMNS: usize = 4;

/// Where the panel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panel {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Panel {
    /// Whether the point is on it.
    #[must_use]
    pub fn contains(self, (x, y): (f64, f64)) -> bool {
        let within = |at: f64, start: u32, len: u32| {
            at >= f64::from(start) && at < f64::from(start.saturating_add(len))
        };
        within(x, self.x, self.w) && within(y, self.y, self.h)
    }
}

/// One row of a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Space before a heading.
    Gap,
    /// A group's title.
    Heading(String),
    /// A chord, a piece of a description, or both.
    Entry {
        /// The chord, or nothing.
        chord: String,
        /// The words beside it, or nothing.
        text: String,
    },
}

/// The sizes for one screen, text size and list. They do not depend on the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// The panel.
    pub panel: Panel,
    /// Height of a row.
    pub row: u32,
    /// Rows of the list that fit.
    pub visible: usize,
    border: u32,
    pad: u32,
    columns: usize,
    column_w: u32,
    chord_w: u32,
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// The size of the text.
fn text_px(theme: &ResolvedTheme, scale: u32) -> f32 {
    font_px(theme.font_size_pt(), scale)
}

impl Metrics {
    /// Sizes for a screen of `size`, a list `model` and a border of `border`: the fewest columns
    /// with which nothing has to scroll, else as many as are readable.
    #[must_use]
    pub fn new(size: (u32, u32), border: u32, px: f32, text: &TextRenderer, model: &Model) -> Self {
        let mut best = Self::with_columns(1, size, border, px, text, model);
        for columns in 2..=MAX_COLUMNS {
            if best.1 {
                break;
            }
            let next = Self::with_columns(columns, size, border, px, text, model);
            // Lines shorter than this are hard to read, unless there is nothing longer.
            let readable = text.measure("Swap with the next", px);
            if next.0.words_w() < readable.min(best.0.words_w()) {
                break;
            }
            best = next;
        }
        best.0
    }

    /// The width of the descriptions in a column.
    const fn words_w(&self) -> u32 {
        self.column_w
            .saturating_sub(self.chord_w.saturating_add(self.pad))
    }

    /// Sizes with this many columns, and whether the whole list is visible with them.
    fn with_columns(
        columns: usize,
        size: (u32, u32),
        border: u32,
        px: f32,
        text: &TextRenderer,
        model: &Model,
    ) -> (Self, bool) {
        let row = (text.metrics(px).height().saturating_mul(5) / 4).max(1);
        let pad = row / 2;
        let lines = || model.sheet().groups.iter().flat_map(|group| &group.lines);
        let chords = lines().flat_map(|line| &line.chords);
        let chord_w = chords.map(|chord| text.measure(chord, px)).max();
        let chord_w = chord_w.unwrap_or(0);
        // Longer descriptions wrap.
        let words_w = lines().map(|line| text.measure(&line.text, px)).max();
        let words_w = words_w
            .unwrap_or(0)
            .min(text.measure("Swap with the window on that side", px));
        let frame = border.saturating_add(pad).saturating_mul(2);
        let margin = row.min(size.0 / 16);
        // Columns are two pads apart.
        let gaps = pad
            .saturating_mul(2)
            .saturating_mul(count(columns).saturating_sub(1));
        let room_w = size
            .0
            .saturating_sub(margin.saturating_mul(2))
            .saturating_sub(frame)
            .saturating_sub(gaps)
            / count(columns).max(1);
        let column_w = chord_w
            .saturating_add(pad)
            .saturating_add(words_w)
            .min(room_w);
        let mut metrics = Self {
            panel: Panel {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            row,
            visible: 0,
            border,
            pad,
            columns,
            column_w,
            chord_w: chord_w.min(column_w.saturating_mul(3) / 5),
        };
        // The prompt, the list, and half a row above and below.
        let chrome = frame.saturating_add(row).saturating_add(pad);
        let room = size.1.saturating_sub(margin.saturating_mul(2));
        let room = usize::try_from(room.saturating_sub(chrome) / row).unwrap_or(0);
        let all = metrics.columns(&model.sheet().groups, px, text);
        let tallest = all.iter().map(Vec::len).max().unwrap_or(0);
        metrics.visible = tallest.min(room).max(1);
        let w = column_w
            .saturating_mul(count(columns))
            .saturating_add(gaps)
            .saturating_add(frame)
            .min(size.0);
        let h = row
            .saturating_mul(count(metrics.visible))
            .saturating_add(chrome)
            .min(size.1);
        metrics.panel = Panel {
            x: size.0.saturating_sub(w) / 2,
            y: size.1.saturating_sub(h) / 2,
            w,
            h,
        };
        (metrics, tallest <= room)
    }

    /// The rows of one shortcut: its chords below each other, its text beside them.
    fn rows(
        self,
        line: &trellis_proto::key_sheet::SheetLine,
        px: f32,
        text: &TextRenderer,
    ) -> Vec<Row> {
        let room = self.words_w();
        let mut words = wrap(&line.text, room, px, text).into_iter();
        let mut chords = line.chords.iter().cloned();
        let mut rows = Vec::new();
        loop {
            let (chord, words) = (chords.next(), words.next());
            if chord.is_none() && words.is_none() {
                return rows;
            }
            rows.push(Row::Entry {
                chord: chord.unwrap_or_default(),
                text: words.unwrap_or_default(),
            });
        }
    }

    /// Puts `groups` into columns as short as they can be, but not shorter than what is visible.
    #[must_use]
    pub fn columns(self, groups: &[SheetGroup], px: f32, text: &TextRenderer) -> Vec<Vec<Row>> {
        let blocks: Vec<(String, Vec<Vec<Row>>)> = groups
            .iter()
            .map(|group| {
                let lines = group.lines.iter().map(|line| self.rows(line, px, text));
                (group.title.clone(), lines.collect())
            })
            .collect();
        let rows: usize = blocks
            .iter()
            .map(|(_, lines)| lines.iter().map(Vec::len).sum::<usize>().saturating_add(2))
            .sum();
        // A few matches stay together in the first column. At `rows` everything is in one
        // column, so this ends.
        let shortest = (rows / self.columns.max(1)).max(self.visible);
        (shortest..rows)
            .map(|height| fill(&blocks, height))
            .find(|columns| columns.len() <= self.columns)
            .unwrap_or_else(|| fill(&blocks, rows))
    }
}

/// Fills columns of up to `height` rows from left to right. A group that does not fit goes on in
/// the next one, under its heading again.
fn fill(blocks: &[(String, Vec<Vec<Row>>)], height: usize) -> Vec<Vec<Row>> {
    let mut columns: Vec<Vec<Row>> = Vec::new();
    let mut column: Vec<Row> = Vec::new();
    for (title, lines) in blocks {
        for (index, rows) in lines.iter().enumerate() {
            // The space and the heading before a group's first line.
            let above = match (index, column.is_empty()) {
                (_, true) => 1,
                (0, false) => 2,
                _ => 0,
            };
            let needs = column
                .len()
                .saturating_add(above)
                .saturating_add(rows.len());
            if needs > height && !column.is_empty() {
                columns.push(std::mem::take(&mut column));
            }
            if index == 0 && !column.is_empty() {
                column.push(Row::Gap);
            }
            if index == 0 || column.is_empty() {
                column.push(Row::Heading(title.clone()));
            }
            column.extend(rows.iter().cloned());
        }
    }
    if !column.is_empty() {
        columns.push(column);
    }
    columns
}

/// Breaks `words` between words into lines of up to `room`; a word that is wider stays whole.
pub(crate) fn wrap(words: &str, room: u32, px: f32, text: &TextRenderer) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in words.split_whitespace() {
        if let Some(line) = lines.last_mut() {
            let longer = format!("{line} {word}");
            if text.measure(&longer, px) <= room {
                *line = longer;
                continue;
            }
        }
        lines.push(word.to_owned());
    }
    lines
}

/// The list as it is on screen: laid out, scrolled and ready to draw.
#[derive(Debug, Clone)]
pub struct View {
    /// The sizes.
    pub metrics: Metrics,
    px: f32,
    scale: u32,
    columns: Vec<Vec<Row>>,
    first: usize,
}

impl View {
    /// Lays the list out for a screen of `size` with `border` logical pixels around the panel.
    #[must_use]
    pub fn new(
        size: (u32, u32),
        scale: u32,
        border: u32,
        theme: &ResolvedTheme,
        text: &TextRenderer,
        model: &Model,
    ) -> Self {
        let px = text_px(theme, scale);
        let metrics = Metrics::new(size, border.saturating_mul(scale), px, text, model);
        let mut view = Self {
            metrics,
            px,
            scale,
            columns: Vec::new(),
            first: 0,
        };
        view.filtered(text, model);
        view
    }

    /// The filter changed: lays the matches out again, from the top.
    pub fn filtered(&mut self, text: &TextRenderer, model: &Model) {
        self.columns = self.metrics.columns(&model.shown(), self.px, text);
        self.first = 0;
    }

    /// The columns shown.
    #[must_use]
    pub fn columns(&self) -> &[Vec<Row>] {
        &self.columns
    }

    /// The first row shown.
    #[must_use]
    pub const fn first(&self) -> usize {
        self.first
    }

    fn rows(&self) -> usize {
        self.columns.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// Scrolls by `rows`, down if positive. Whether anything moved.
    pub fn scroll(&mut self, rows: isize) -> bool {
        let last = self.rows().saturating_sub(self.metrics.visible);
        let to = self.first.saturating_add_signed(rows).min(last);
        std::mem::replace(&mut self.first, to) != to
    }

    /// Draws over all of `pixels` (`Argb8888`, `size` in pixels): the panel, and nothing around
    /// it.
    pub fn draw(
        &self,
        pixels: &mut [u8],
        size: (u32, u32),
        theme: &ResolvedTheme,
        text: &TextRenderer,
        model: &Model,
    ) {
        let mut canvas = Canvas::new(pixels, size.0, size.1);
        canvas.fill_rect(0, 0, size.0, size.1, Color32::TRANSPARENT);
        let Metrics {
            panel,
            row,
            border,
            pad,
            ..
        } = self.metrics;
        canvas.fill_rect(panel.x, panel.y, panel.w, panel.h, theme.accent);
        let inner = Panel {
            x: panel.x.saturating_add(border),
            y: panel.y.saturating_add(border),
            w: panel.w.saturating_sub(border.saturating_mul(2)),
            h: panel.h.saturating_sub(border.saturating_mul(2)),
        };
        canvas.fill_rect(inner.x, inner.y, inner.w, inner.h, theme.background);

        let left = inner.x.saturating_add(pad);
        let room = inner.w.saturating_sub(pad.saturating_mul(2));
        let metrics = text.metrics(self.px);
        let mut write = |x: u32, top: u32, words: &str, room: u32, color: Color32| {
            let baseline = metrics.centered_baseline(top, row);
            let words = text.ellipsize(words, self.px, room);
            text.draw(&mut canvas, x, baseline, &words, self.px, color);
        };
        let top = inner.y.saturating_add(pad);
        let title = "Keyboard shortcuts";
        write(left, top, title, room, theme.accent);
        let typed_at = text.measure(title, self.px).saturating_add(row);
        let (typed, color) = match (model.filter(), self.columns.is_empty()) {
            ("", _) => ("Type to search".to_owned(), theme.muted),
            (typed, false) => (format!("{typed}▏"), theme.foreground),
            (typed, true) => (format!("{typed}▏ is not in the list"), theme.foreground),
        };
        let typed_room = room.saturating_sub(typed_at);
        write(
            left.saturating_add(typed_at),
            top,
            &typed,
            typed_room,
            color,
        );

        let list_top = top.saturating_add(row).saturating_add(pad);
        let step = self.metrics.column_w.saturating_add(pad.saturating_mul(2));
        let beside = self.metrics.chord_w.saturating_add(pad);
        for (index, column) in self.columns.iter().enumerate() {
            let x = left.saturating_add(step.saturating_mul(count(index)));
            let shown = column.iter().skip(self.first).take(self.metrics.visible);
            for (line, entry) in shown.enumerate() {
                let y = list_top.saturating_add(row.saturating_mul(count(line)));
                match entry {
                    Row::Gap => {}
                    Row::Heading(title) => {
                        write(x, y, title, self.metrics.column_w, theme.accent);
                    }
                    Row::Entry { chord, text } => {
                        write(x, y, chord, self.metrics.chord_w, theme.muted);
                        let room = self.metrics.column_w.saturating_sub(beside);
                        write(x.saturating_add(beside), y, text, room, theme.foreground);
                    }
                }
            }
        }
        self.draw_scroll_bar(&mut canvas, inner, list_top, theme);
    }

    /// A bar at the right edge that says how much of the list is on screen, if not all is.
    fn draw_scroll_bar(
        &self,
        canvas: &mut Canvas<'_>,
        inner: Panel,
        top: u32,
        theme: &ResolvedTheme,
    ) {
        let (rows, visible) = (count(self.rows()), count(self.metrics.visible));
        if rows <= visible {
            return;
        }
        let track = visible.saturating_mul(self.metrics.row);
        let width = self.scale.saturating_mul(3);
        canvas.fill_rect(
            inner
                .x
                .saturating_add(inner.w)
                .saturating_sub(width.saturating_mul(2)),
            top.saturating_add(track.saturating_mul(count(self.first)) / rows),
            width,
            track.saturating_mul(visible) / rows,
            theme.muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::TrellisConfig;
    use trellis_proto::key_sheet::KeySheet;

    use super::super::model::tests::{line, sample};
    use super::*;

    fn theme() -> ResolvedTheme {
        ResolvedTheme::from_config(&TrellisConfig::default().theme)
    }

    /// As many shortcuts as Trellis has, in two groups.
    fn long() -> Model {
        let lines = |many: usize, name: &str| SheetGroup {
            title: name.to_owned(),
            lines: (0..many)
                .map(|index| line(&["Super+Shift+X"], &format!("{name} number {index}")))
                .collect(),
        };
        Model::new(KeySheet {
            groups: vec![lines(40, "Windows"), lines(10, "Open")],
        })
    }

    fn view(size: (u32, u32), model: &Model) -> View {
        View::new(size, 1, 2, &theme(), &TextRenderer::pixel_fallback(), model)
    }

    /// The entries of all columns, top to bottom and left to right.
    fn entries(view: &View) -> Vec<String> {
        let rows = view.columns().iter().flatten();
        rows.filter_map(|row| match row {
            Row::Entry { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn a_wide_screen_has_columns_and_shows_everything() {
        let view = view((1920, 1080), &long());
        assert!(view.columns().len() > 1, "{:?}", view.metrics);
        assert_eq!(entries(&view).len(), 50, "each line once");
        let tallest = view.columns().iter().map(Vec::len).max();
        assert_eq!(tallest, Some(view.metrics.visible), "nothing to scroll");
        for column in view.columns() {
            assert!(matches!(column.first(), Some(Row::Heading(_))));
        }
    }

    #[test]
    fn the_panel_is_on_every_screen_and_what_does_not_fit_scrolls() {
        for size in [
            (1920, 1080),
            (1280, 720),
            (640, 480),
            (320, 240),
            (40, 30),
            (1, 1),
        ] {
            let mut view = view(size, &long());
            let panel = view.metrics.panel;
            assert!(
                panel.x + panel.w <= size.0 && panel.y + panel.h <= size.1,
                "{size:?}"
            );
            let rows = view.columns().iter().map(Vec::len).max().unwrap_or(0);
            let last = rows.saturating_sub(view.metrics.visible);
            assert_eq!(view.scroll(1000), last > 0, "{size:?}");
            assert_eq!(view.first(), last);
            assert!(!view.scroll(1), "it ends at the end");
            assert_eq!(view.scroll(-1000), last > 0);
            assert_eq!(view.first(), 0);
        }
    }

    #[test]
    fn filtering_keeps_the_panel_and_starts_at_the_top() {
        let mut model = long();
        let mut view = view((1000, 400), &model);
        assert!(view.scroll(3));
        let before = view.metrics;
        model.insert("number 9");
        view.filtered(&TextRenderer::pixel_fallback(), &model);
        assert_eq!(view.metrics, before);
        assert_eq!(view.first(), 0);
        assert_eq!(
            entries(&view),
            [
                "Windows number 9",
                "Windows number 19",
                "Windows number 29",
                "Windows number 39",
                "Open number 9"
            ]
        );
        assert_eq!(view.columns().len(), 1, "a few stay together");
        model.insert("!");
        view.filtered(&TextRenderer::pixel_fallback(), &model);
        assert_eq!(view.columns().len(), 0);
    }

    #[test]
    fn two_chords_are_below_each_other_with_the_text_beside_the_first() {
        let view = view((1920, 1080), &Model::new(sample()));
        let entry = |chord: &str, text: &str| Row::Entry {
            chord: chord.to_owned(),
            text: text.to_owned(),
        };
        let rows: Vec<Row> = view.columns().iter().flatten().cloned().collect();
        let close = rows.windows(2).find(|pair| {
            *pair
                == [
                    entry("Super+C", "Close the window"),
                    entry("Super+Shift+Q", ""),
                ]
        });
        assert!(close.is_some(), "{rows:?}");
    }

    #[test]
    fn long_words_wrap_and_none_is_lost() {
        let text = TextRenderer::pixel_fallback();
        let room = text.measure("one two", 16.0);
        assert_eq!(
            wrap("one two three", room, 16.0, &text),
            ["one two", "three"]
        );
        assert_eq!(wrap("one two", room - 1, 16.0, &text), ["one", "two"]);
        assert_eq!(wrap("one two", 0, 16.0, &text), ["one", "two"]);
        assert_eq!(wrap("", room, 16.0, &text), [""; 0]);
    }

    #[test]
    fn the_screen_around_the_panel_stays_clear() -> Result<(), &'static str> {
        let model = Model::new(sample());
        let (width, height) = (1280, 720);
        let view = view((width, height), &model);
        let mut pixels = vec![7_u8; 1280 * 720 * 4];
        let text = TextRenderer::pixel_fallback();
        view.draw(&mut pixels, (width, height), &theme(), &text, &model);
        let canvas = Canvas::new(&mut pixels, width, height);
        let panel = view.metrics.panel;
        assert_eq!(canvas.pixel(panel.x - 1, panel.y), Some([0; 4]));
        let border = canvas.pixel(panel.x, panel.y).ok_or("no border")?;
        assert_eq!(border[3], 255);
        assert!(panel.contains((f64::from(panel.x), f64::from(panel.y))));
        assert!(!panel.contains((f64::from(panel.x) - 0.5, f64::from(panel.y))));
        assert!(!panel.contains((f64::from(panel.x), f64::from(panel.y + panel.h))));
        Ok(())
    }
}
