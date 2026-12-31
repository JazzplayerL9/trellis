//! The strip with the tabs of a window group: where each tab is, and its picture.
//!
//! The strip lies above the window, inside the tile (`workspace::groups` keeps the room free).
//! It is drawn once and again only when what it says changes; the renderers treat it like any
//! other `wl_shm` surface.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), read 2026-12-31
//! - **Hyprland** (`render/decorations/CHyprGroupBarDecoration.cpp`, BSD-3-Clause, behaviour
//!   only): a strip above the window with equal tabs and titles cut to fit; a click shows a tab,
//!   the middle button closes it when let go there, the wheel goes through them. There the
//!   wheel goes round; here it stops at the ends, so that a quick turn has a known result.
//! - **sway** (`sway/tree/arrange.c`, MIT, behaviour only): the title bars take their room from
//!   the tile, not from the neighbours.

use trellis_draw::Color32;
use trellis_draw::canvas::Canvas;
use trellis_draw::text::{TextRenderer, font_px};
use trellis_proto::Rect;
use trellis_proto::config::{RgbaColor, ThemeConfig};

use super::mix;
use super::shape::px;

/// Height of the strip, logical pixels.
pub const STRIP_HEIGHT: u32 = 24;
/// Free space between the strip and its window, logical pixels.
pub const STRIP_GAP: u32 = 4;
/// Free space between two tabs, logical pixels.
pub const BETWEEN: u32 = 4;
/// The largest text that fits, in points.
const LARGEST_TEXT_PT: f32 = 11.0;
/// More of a title is never looked at.
const TITLE_CHARS: usize = 200;

/// Where the strip of a window at `frame` is, logical pixels.
#[must_use]
pub fn strip_over(frame: Rect) -> Rect {
    let up = i32::try_from(STRIP_HEIGHT + STRIP_GAP).unwrap_or(0);
    Rect {
        y: frame.y.saturating_sub(up),
        height: STRIP_HEIGHT,
        ..frame
    }
}

/// What is left of a tile for the window under its strip. All of it if it is too low for both.
#[must_use]
pub fn under_strip(tile: Rect) -> Rect {
    let room = STRIP_HEIGHT + STRIP_GAP;
    if tile.height < room.saturating_mul(2) {
        return tile;
    }
    Rect {
        y: tile.y.saturating_add(i32::try_from(room).unwrap_or(0)),
        height: tile.height - room,
        ..tile
    }
}

/// One tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// What it says.
    pub title: String,
    /// It is the one that is seen.
    pub shown: bool,
    /// Its window asks for attention.
    pub urgent: bool,
}

/// All that the picture of a strip depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    /// Width in physical pixels.
    pub width: u32,
    /// Output scale.
    pub scale: u32,
    /// From left to right.
    pub tabs: Vec<Tab>,
    /// The group has the keyboard.
    pub focused: bool,
    /// Its colours.
    pub colors: StripColors,
    /// Text size in points.
    pub font_pt: f32,
    /// Corner radius of the windows, logical pixels.
    pub radius: u32,
}

/// The colours of a strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripColors {
    background: RgbaColor,
    foreground: RgbaColor,
    muted: RgbaColor,
    accent: RgbaColor,
    urgent: RgbaColor,
}

impl StripColors {
    /// The colours of `theme`; its defaults for any that cannot be read.
    #[must_use]
    pub fn from_theme(theme: &ThemeConfig) -> Self {
        let usual = ThemeConfig::default();
        let color = |hex: &str, usual: &str| {
            RgbaColor::parse_hex("theme", hex)
                .or_else(|_| RgbaColor::parse_hex("theme", usual))
                .unwrap_or(RgbaColor {
                    r: 128,
                    g: 128,
                    b: 128,
                    a: 255,
                })
        };
        Self {
            background: color(&theme.background, &usual.background),
            foreground: color(&theme.foreground, &usual.foreground),
            muted: color(&theme.muted, &usual.muted),
            accent: color(&theme.border_focused, &usual.border_focused),
            urgent: color(&theme.urgent, &usual.urgent),
        }
    }
}

/// Where among `count` tabs a new one goes that is dropped at `x` on a strip `width` wide:
/// between the two whose middles are to its left and right.
#[must_use]
pub fn slot_at(width: u32, count: usize, x: f64) -> usize {
    let middle = |index: usize| {
        let (start, wide) = tab_span(width, BETWEEN, count, index);
        f64::from(start) + f64::from(wide) / 2.0
    };
    (0..count).filter(|&index| middle(index) < x).count()
}

/// Start and width of tab `index` of `count` in a strip `width` wide, with `between` free
/// between two. The tabs differ by one pixel at most and fill the strip exactly.
#[must_use]
pub fn tab_span(width: u32, between: u32, count: usize, index: usize) -> (u32, u32) {
    let count = u32::try_from(count).unwrap_or(u32::MAX).max(1);
    let index = u32::try_from(index).unwrap_or(u32::MAX).min(count - 1);
    // Many tabs in a narrow strip lie side by side.
    let gaps = between.saturating_mul(count - 1);
    let between = if gaps >= width / 2 { 0 } else { between };
    let room = u64::from(width.saturating_sub(between.saturating_mul(count - 1)));
    let edge = |n: u32| u32::try_from(room * u64::from(n) / u64::from(count)).unwrap_or(width);
    let start = edge(index);
    (
        start.saturating_add(between.saturating_mul(index)),
        edge(index + 1).saturating_sub(start),
    )
}

/// The tab at `x` of a strip of `count` tabs `width` wide, logical pixels. The space between two
/// belongs to the one before it.
#[must_use]
pub fn tab_at(width: u32, count: usize, x: f64) -> Option<usize> {
    if x < 0.0 || x >= f64::from(width) {
        return None;
    }
    (0..count)
        .rev()
        .find(|&index| x >= f64::from(tab_span(width, BETWEEN, count, index).0))
}

const fn color32(c: RgbaColor) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

impl Strip {
    /// Height in physical pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        STRIP_HEIGHT.saturating_mul(self.scale)
    }

    /// Its picture, RGBA with the colour multiplied by the alpha.
    #[must_use]
    pub fn draw(&self, text: &TextRenderer) -> Vec<u8> {
        let (width, height) = (self.width, self.height());
        let bytes = u64::from(width) * u64::from(height) * 4;
        let mut pixels = vec![0_u8; usize::try_from(bytes).unwrap_or(0)];
        let mut canvas = Canvas::new(&mut pixels, width, height);
        for (index, tab) in self.tabs.iter().enumerate() {
            let between = BETWEEN.saturating_mul(self.scale);
            let span = tab_span(width, between, self.tabs.len(), index);
            self.draw_tab(&mut canvas, text, tab, span);
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            // The canvas has the byte order of `wl_shm`: blue first.
            pixel.swap(0, 2);
        }
        pixels
    }

    fn draw_tab(
        &self,
        canvas: &mut Canvas<'_>,
        text: &TextRenderer,
        tab: &Tab,
        (x, width): (u32, u32),
    ) {
        let colors = &self.colors;
        let (fill, ink) = match (tab.urgent, tab.shown, self.focused) {
            (true, ..) => (colors.urgent, colors.background),
            (_, true, true) => (colors.accent, colors.background),
            (_, true, false) => (mix(colors.background, colors.accent, 40), colors.foreground),
            _ => (colors.background, colors.muted),
        };
        let height = self.height();
        let radius = self
            .radius
            .min(STRIP_HEIGHT / 3)
            .saturating_mul(self.scale)
            .min(width / 2);
        canvas.fill_rounded_rect(x, 0, width, height, px(radius), color32(fill));
        let size = font_px(self.font_pt.min(LARGEST_TEXT_PT), self.scale);
        let margin = self.scale.saturating_mul(8);
        let room = width.saturating_sub(margin.saturating_mul(2));
        let title: String = tab
            .title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(TITLE_CHARS)
            .collect();
        let title = text.ellipsize(title.trim(), size, room);
        if title.is_empty() {
            return;
        }
        let left = room.saturating_sub(text.measure(&title, size)) / 2;
        let baseline = text.metrics(size).centered_baseline(0, height);
        text.draw(
            canvas,
            x.saturating_add(margin).saturating_add(left),
            baseline,
            &title,
            size,
            color32(ink),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(titles: &[&str]) -> Strip {
        Strip {
            width: 400,
            scale: 1,
            tabs: titles
                .iter()
                .enumerate()
                .map(|(index, title)| Tab {
                    title: (*title).to_owned(),
                    shown: index == 0,
                    urgent: false,
                })
                .collect(),
            focused: true,
            colors: StripColors::from_theme(&ThemeConfig::default()),
            font_pt: 11.0,
            radius: 10,
        }
    }

    fn pixel(picture: &[u8], strip: &Strip, x: u32, y: u32) -> Option<[u8; 4]> {
        let at = usize::try_from((y * strip.width + x) * 4).ok()?;
        picture.get(at..at + 4)?.try_into().ok()
    }

    #[test]
    fn a_dropped_tab_goes_between_the_middles() {
        for (x, slot) in [
            (-5.0, 0),
            (40.0, 0),
            (60.0, 1),
            (140.0, 1),
            (170.0, 2),
            (999.0, 2),
        ] {
            assert_eq!(slot_at(204, 2, x), slot, "{x}");
        }
        assert_eq!(slot_at(100, 0, 50.0), 0);
    }

    #[test]
    fn the_tabs_fill_the_strip_and_do_not_overlap() {
        for width in [0, 1, 7, 100, 399, 1920] {
            for count in 1..40 {
                let mut end = 0;
                for index in 0..count {
                    let (x, w) = tab_span(width, BETWEEN, count, index);
                    assert!(x >= end, "{width} {count} {index}");
                    end = x + w;
                }
                assert_eq!(end, width, "{width} {count}");
            }
        }
    }

    #[test]
    fn every_place_in_the_strip_belongs_to_the_tab_that_is_drawn_there() {
        for count in 1..12 {
            for index in 0..count {
                let (x, w) = tab_span(400, BETWEEN, count, index);
                assert_eq!(tab_at(400, count, f64::from(x)), Some(index));
                assert_eq!(tab_at(400, count, f64::from(x + w - 1)), Some(index));
            }
            assert_eq!(tab_at(400, count, 400.0), None);
            assert_eq!(tab_at(400, count, -0.5), None);
        }
    }

    #[test]
    fn the_tab_shown_has_the_accent_and_the_corners_are_clear() {
        let strip = strip(&["", ""]);
        let picture = strip.draw(&TextRenderer::pixel_fallback());
        let accent = strip.colors.accent;
        let ground = strip.colors.background;
        assert_eq!(
            pixel(&picture, &strip, 100, 12),
            Some([accent.r, accent.g, accent.b, 255])
        );
        assert_eq!(
            pixel(&picture, &strip, 300, 12),
            Some([ground.r, ground.g, ground.b, 255])
        );
        assert_eq!(pixel(&picture, &strip, 0, 0).map(|p| p[3]), Some(0));
        assert_eq!(pixel(&picture, &strip, 199, 12).map(|p| p[3]), Some(0));
    }

    #[test]
    fn any_title_and_any_width_can_be_drawn() {
        let text = TextRenderer::pixel_fallback();
        let long = "x".repeat(5000);
        let mut strip = strip(&["a\nb\u{7}", &long, "日本語", ""]);
        for width in [0, 1, 3, 17, 40, 400] {
            strip.width = width;
            let bytes = usize::try_from(width * strip.height() * 4).unwrap_or(0);
            assert_eq!(strip.draw(&text).len(), bytes);
        }
    }
}
