//! The panel's fonts at one size: measuring words and finding where long text has to break.
//!
//! Shaping is the expensive part of layout, so each stretch of text is shaped once: a word's
//! width is cached, and the breaks of a long stretch all come from the cluster positions of a
//! single shaping ([`TextRenderer::advances`]) instead of measuring one candidate after
//! another. Long text is shaped in chunks of [`CHUNK_BYTES`], and the breaks of a chunk are
//! cached too, so text that grows at its end only costs its last chunk again.
//!
//! # Research (Rule #5)
//! The `HarfBuzz` manual ("Clusters") defines the cluster value of a glyph as the first
//! character it stands for, never decreasing within a left-to-right run; that is what maps
//! advances back to text. `parley` and `cosmic-text` also shape a paragraph once and then break
//! lines over cluster advances. Neither is used here: they bring their own font stack, and the
//! panel needs only this one step of them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::text::{TextRenderer, ceil_px};

/// Most cached word widths before the cache starts over.
const MAX_CACHED_WIDTHS: usize = 20_000;

/// Most cached chunks before that cache starts over.
const MAX_CACHED_CHUNKS: usize = 4_000;

/// How much text is shaped at a time when looking for line breaks, in bytes.
const CHUNK_BYTES: usize = 2 * 1024;

/// Lines broken off the start of a text: where each ends (in bytes) and its width.
pub type Breaks = Rc<Vec<(usize, u32)>>;

/// How a long text breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BreakRule {
    /// Set in the fixed-width font.
    pub code: bool,
    /// Break after a space where there is one.
    pub at_spaces: bool,
    /// The longest line, in buffer pixels.
    pub max: u32,
}

/// The panel's fonts at one size.
#[derive(Debug)]
pub struct Fonts {
    /// The theme's font.
    pub body: Arc<TextRenderer>,
    /// A fixed-width font for code.
    pub mono: Arc<TextRenderer>,
    /// Text size in buffer pixels.
    pub size_px: f32,
    /// The output scale.
    pub scale: u32,
    widths: RefCell<HashMap<(bool, String), u32>>,
    chunks: RefCell<HashMap<(BreakRule, bool, String), Breaks>>,
}

impl Fonts {
    /// Fonts at `size_px` buffer pixels on an output with integer `scale`.
    #[must_use]
    pub fn new(body: Arc<TextRenderer>, mono: Arc<TextRenderer>, size_px: f32, scale: u32) -> Self {
        Self {
            body,
            mono,
            size_px,
            scale,
            widths: RefCell::default(),
            chunks: RefCell::default(),
        }
    }

    /// Whether these are the fonts [`Self::new`] would make, so that what was laid out with
    /// them can stay.
    #[must_use]
    pub fn are(
        &self,
        body: &Arc<TextRenderer>,
        mono: &Arc<TextRenderer>,
        size_px: f32,
        scale: u32,
    ) -> bool {
        Arc::ptr_eq(&self.body, body)
            && Arc::ptr_eq(&self.mono, mono)
            && self.size_px.to_bits() == size_px.to_bits()
            && self.scale == scale
    }

    /// `logical` pixels in buffer pixels.
    #[must_use]
    pub const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    /// The renderer for code or for ordinary text.
    #[must_use]
    pub const fn face(&self, code: bool) -> &Arc<TextRenderer> {
        if code { &self.mono } else { &self.body }
    }

    /// Height of one line of text, with a little air.
    #[must_use]
    pub fn line_height(&self) -> u32 {
        let text = self
            .body
            .metrics(self.size_px)
            .height()
            .max(self.mono.metrics(self.size_px).height());
        text.saturating_add(self.px(3))
    }

    /// Width of `text`.
    #[must_use]
    pub fn width(&self, text: &str, code: bool) -> u32 {
        let key = (code, text.to_owned());
        if let Some(width) = self.widths.borrow().get(&key) {
            return *width;
        }
        let width = self.face(code).measure(text, self.size_px);
        let mut widths = self.widths.borrow_mut();
        if widths.len() >= MAX_CACHED_WIDTHS {
            widths.clear();
        }
        widths.insert(key, width);
        width
    }

    /// The first lines of `text` (which has no newline). Always at least one, each at least
    /// one cluster long; call again with what follows them until nothing does.
    #[must_use]
    pub fn first_lines(&self, text: &str, rule: BreakRule) -> Breaks {
        let first_char = text.chars().next().map_or(0, char::len_utf8);
        let end = text.floor_char_boundary(CHUNK_BYTES).max(first_char);
        let chunk = text.get(..end).unwrap_or(text);
        let whole = chunk.len() == text.len();
        let key = (rule, whole, chunk.to_owned());
        if let Some(lines) = self.chunks.borrow().get(&key) {
            return Rc::clone(lines);
        }
        let advances = self.face(rule.code).advances(chunk, self.size_px);
        let lines = Rc::new(break_chunk(chunk, &advances, whole, rule));
        let mut chunks = self.chunks.borrow_mut();
        if chunks.len() >= MAX_CACHED_CHUNKS {
            chunks.clear();
        }
        chunks.insert(key, Rc::clone(&lines));
        lines
    }
}

/// Breaks `chunk` by its cluster `advances`. If the text goes on after it (`!whole`), its last,
/// unfinished line is left for the next chunk to start with.
fn break_chunk(
    chunk: &str,
    advances: &[(usize, f32)],
    whole: bool,
    rule: BreakRule,
) -> Vec<(usize, u32)> {
    let mut lines = Vec::new();
    let mut rest = advances;
    let mut from = 0.0;
    while let Some((end, x)) = rest.last().copied() {
        let fitting = rest.partition_point(|(_, x)| ceil_px(x - from) <= rule.max);
        if fitting == rest.len() {
            if whole || lines.is_empty() {
                lines.push((end, ceil_px(x - from)));
            }
            break;
        }
        let mut take = fitting.max(1);
        if rule.at_spaces {
            let after_space =
                |(end, _): &(usize, f32)| chunk.get(..*end).is_some_and(|t| t.ends_with(' '));
            let fits = rest.get(..take).unwrap_or_default();
            take = fits.iter().rposition(after_space).map_or(take, |i| i + 1);
        }
        let Some((line, after)) = rest.split_at_checked(take) else {
            break;
        };
        if let Some((end, x)) = line.last() {
            lines.push((*end, ceil_px(x - from)));
            from = *x;
        }
        rest = after;
    }
    if lines.is_empty() {
        lines.push((chunk.len(), 0));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{TextError, test_renderer};

    fn all_lines(fonts: &Fonts, text: &str, rule: BreakRule) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let mut from = 0;
            for (end, width) in fonts.first_lines(rest, rule).iter() {
                out.push((rest.get(from..*end).unwrap_or("?").to_owned(), *width));
                from = *end;
            }
            rest = rest.get(from..).unwrap_or_default();
        }
        out
    }

    #[test]
    fn lines_are_as_long_as_fits_across_chunks() -> Result<(), TextError> {
        let outline = Arc::new(test_renderer()?);
        for face in [outline, Arc::new(TextRenderer::pixel_fallback())] {
            let fonts = Fonts::new(Arc::clone(&face), face, 16.0, 1);
            let text = "abc def \u{e9}ghi jklm ".repeat(400);
            for at_spaces in [false, true] {
                let rule = BreakRule {
                    code: false,
                    at_spaces,
                    max: 150,
                };
                let lines = all_lines(&fonts, &text, rule);
                let joined: String = lines.iter().map(|(t, _)| t.as_str()).collect();
                assert_eq!(joined, text, "nothing lost or repeated");
                for pair in lines.windows(2) {
                    let [(line, width), (next, _)] = pair else {
                        continue;
                    };
                    assert!(*width <= 150);
                    // The next piece would not have fitted (a pixel of rounding aside).
                    let next = if at_spaces {
                        assert!(line.ends_with(' '), "{line:?}");
                        next.split_inclusive(' ').next()
                    } else {
                        next.get(..next.ceil_char_boundary(1))
                    };
                    let longer = format!("{line}{}", next.unwrap_or_default());
                    assert!(fonts.width(&longer, false) >= 150, "{line:?} then {next:?}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn nothing_fitting_still_moves_on() -> Result<(), TextError> {
        let face = Arc::new(test_renderer()?);
        let fonts = Fonts::new(Arc::clone(&face), face, 16.0, 1);
        let rule = BreakRule {
            code: true,
            at_spaces: false,
            max: 0,
        };
        let lines = all_lines(&fonts, "abc", rule);
        assert_eq!(lines.len(), 3);
        assert_eq!(*fonts.first_lines("", rule), [(0, 0)]);
        Ok(())
    }

    #[test]
    fn only_a_changed_font_size_or_scale_is_new() -> Result<(), TextError> {
        let (a, b) = (Arc::new(test_renderer()?), Arc::new(test_renderer()?));
        let fonts = Fonts::new(Arc::clone(&a), Arc::clone(&a), 16.0, 1);
        assert!(fonts.are(&a, &a, 16.0, 1));
        assert!(!fonts.are(&b, &a, 16.0, 1));
        assert!(!fonts.are(&a, &b, 16.0, 1));
        assert!(!fonts.are(&a, &a, 17.0, 1));
        assert!(!fonts.are(&a, &a, 16.0, 2));
        Ok(())
    }
}
