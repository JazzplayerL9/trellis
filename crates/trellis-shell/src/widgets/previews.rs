//! Small pictures of widgets for the drawer.
//!
//! A preview is the card as it looks with the pointer elsewhere, drawn like on the desktop and
//! made smaller by averaging. Only pixels leave this process, so there is nothing in one to
//! click.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::card::Card;
use super::desk::Item;
use super::scene::{Look, Scene};
use crate::gallery::wire::{PREVIEW, Picture};

/// How long the pictures are kept after the drawer last asked.
pub(super) const KEEP: Duration = Duration::from_secs(5);

struct Shown {
    card: Card,
    look: (u64, u32),
    picture: Picture,
}

/// The pictures of the widgets on view in the drawer.
pub struct Previews {
    shown: HashMap<i64, Shown>,
    version: u64,
    looked: Option<Instant>,
}

/// From the clock, so a drawer never takes a picture of this process for the same number from
/// the process before.
pub(super) fn first_version() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| u64::try_from(t.as_micros()).ok())
        .unwrap_or(1)
}

impl Default for Previews {
    fn default() -> Self {
        Self {
            shown: HashMap::new(),
            version: first_version(),
            looked: None,
        }
    }
}

impl Previews {
    /// The picture of `item`, drawn anew only if it looks different; `None` until its script
    /// has run, and for one that no picture of the screen may show ([`Item::reads_programs`]).
    pub fn of(&mut self, item: &Item, look: &Look, look_version: u64) -> Option<&Picture> {
        if item.reads_programs() {
            return None;
        }
        let id = item.widget.id;
        let card = Card::at_rest(&item.widget.title, item.contents.clone()?, item.width);
        let look_id = (look_version, look.scale);
        let same = self
            .shown
            .get(&id)
            .is_some_and(|s| s.card == card && s.look == look_id);
        if !same {
            self.version += 1;
            let mut picture = small(&card, look)?;
            picture.id = id;
            picture.version = self.version;
            let shown = Shown {
                card,
                look: look_id,
                picture,
            };
            self.shown.insert(id, shown);
        }
        self.shown.get(&id).map(|s| &s.picture)
    }

    /// The drawer looked at `want`; other pictures are not needed any more.
    pub fn looked(&mut self, want: &[(i64, u64)], now: Instant) {
        self.shown.retain(|id, _| want.iter().any(|(w, _)| w == id));
        self.looked = Some(now);
    }

    /// When [`Self::tidy`] has something to do.
    #[must_use]
    pub fn due(&self) -> Option<Instant> {
        self.looked.map(|at| at + KEEP)
    }

    /// Drops the pictures once the drawer is closed.
    pub fn tidy(&mut self, now: Instant) {
        if self
            .looked
            .is_some_and(|at| now.saturating_duration_since(at) >= KEEP)
        {
            self.shown.clear();
            self.looked = None;
        }
    }
}

/// `card`, fitted into [`PREVIEW`]. One that is smaller stays as it is.
fn small(card: &Card, look: &Look) -> Option<Picture> {
    fitted(&card.compose(look), look, PREVIEW)
}

/// `scene`, fitted into `most` logical pixels.
pub(super) fn fitted(scene: &Scene, look: &Look, most: (u32, u32)) -> Option<Picture> {
    let (w, h) = scene.size;
    let mut pixels = vec![0; usize::try_from(u64::from(w) * u64::from(h) * 4).ok()?];
    Card::paint(scene, look, &mut pixels);
    let (most_w, most_h) = (look.px(most.0), look.px(most.1));
    let size = if w <= most_w && h <= most_h {
        (w, h)
    } else if u64::from(w) * u64::from(most_h) >= u64::from(h) * u64::from(most_w) {
        (most_w, (h * most_w / w).max(1))
    } else {
        ((w * most_h / h).max(1), most_h)
    };
    let pixels = shrink(&pixels, (w, h), size)?;
    Some(Picture {
        id: 0,
        version: 0,
        size,
        pixels,
    })
}

/// The source pixels that target pixel `n` of `to` covers in `from`, at least one.
fn span(n: u32, from: u32, to: u32) -> (usize, usize) {
    let edge = |n: u32| u64::from(n) * u64::from(from) / u64::from(to.max(1));
    let (start, end) = (edge(n), edge(n + 1));
    let index = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
    (index(start), index(end.max(start + 1)))
}

/// Averages premultiplied pixels of size `from` down to size `to`.
fn shrink(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Option<Vec<u8>> {
    if from == to {
        return Some(pixels.to_vec());
    }
    let stride = usize::try_from(from.0).ok()? * 4;
    let mut out = Vec::with_capacity(usize::try_from(u64::from(to.0) * u64::from(to.1) * 4).ok()?);
    for y in 0..to.1 {
        let (top, bottom) = span(y, from.1, to.1);
        for x in 0..to.0 {
            let (left, right) = span(x, from.0, to.0);
            let mut sum = [0_u32; 4];
            let mut count = 0_u32;
            for row in top..bottom {
                let run = pixels.get(row * stride + left * 4..row * stride + right * 4)?;
                for pixel in run.as_chunks::<4>().0 {
                    for (total, channel) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*channel);
                    }
                    count += 1;
                }
            }
            let half = count / 2;
            out.extend(sum.map(|s| u8::try_from((s + half) / count.max(1)).unwrap_or(u8::MAX)));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextRenderer;
    use crate::theme::ResolvedTheme;
    use crate::widgets::card::Contents;
    use std::sync::Arc;

    #[test]
    fn averaging_covers_every_pixel_once() {
        let mut from = Vec::new();
        for n in 0..5_u8 {
            from.extend([n * 10, 0, 255, 255]);
        }
        let halved = shrink(&from, (5, 1), (2, 1)).unwrap_or_default();
        assert_eq!(halved, [5, 0, 255, 255, 30, 0, 255, 255]);
        assert_eq!(shrink(&from, (5, 1), (5, 1)), Some(from.clone()));
        assert_eq!(shrink(&from, (5, 2), (2, 1)), None, "too few pixels");
    }

    #[test]
    fn a_preview_fits_whatever_the_card() {
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        for scale in [1, 2, 4] {
            let look = Look {
                text: Arc::new(TextRenderer::pixel_fallback()),
                theme,
                scale,
            };
            let problem = |n: usize| Contents::Problem("why ".repeat(n));
            for (width, n) in [(120, 1), (260, 40), (400, 1), (600, 400)] {
                let card = Card::at_rest("A", problem(n), Some(width));
                let picture = small(&card, &look).unwrap_or(Picture {
                    id: 0,
                    version: 0,
                    size: (0, 0),
                    pixels: Vec::new(),
                });
                let (w, h) = picture.size;
                assert!(w > 0 && w <= PREVIEW.0 * scale, "{w}");
                assert!(h > 0 && h <= PREVIEW.1 * scale, "{h}");
                assert_eq!(
                    u64::try_from(picture.pixels.len()),
                    Ok(u64::from(w * h * 4))
                );
            }
        }
    }

    #[test]
    fn pictures_have_a_time_to_go() {
        let mut previews = Previews::default();
        let now = Instant::now();
        assert_eq!(previews.due(), None);
        previews.looked(&[], now);
        assert_eq!(previews.due(), Some(now + KEEP));
        previews.tidy(now + KEEP);
        assert_eq!(previews.due(), None, "no wake-up for nothing");
    }
}
