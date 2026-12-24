//! Pictures of widgets, for the AI to look at what it made and for the documentation.

use std::sync::Arc;

use super::card::Card;
use super::scene::{Look, Scene, mix};
use crate::canvas::Canvas;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// Buffer pixels per logical pixel in a picture.
pub const PREVIEW_SCALE: u32 = 2;

/// Space around the widget, in logical pixels.
const MARGIN: u32 = 16;

/// The look pictures are drawn with.
#[must_use]
pub const fn look(text: Arc<TextRenderer>, theme: ResolvedTheme) -> Look {
    Look {
        text,
        theme,
        scale: PREVIEW_SCALE,
    }
}

/// `card` as a PNG, on a plain backdrop a little lighter than the widget.
///
/// # Errors
/// A sentence when encoding fails, which a card's size rules out.
pub fn png(card: &Card, look: &Look) -> Result<Vec<u8>, String> {
    picture(&[card], look)
}

/// Several cards side by side.
///
/// # Errors
/// As for [`png()`].
pub fn picture(cards: &[&Card], look: &Look) -> Result<Vec<u8>, String> {
    let margin = look.px(MARGIN);
    let scenes: Vec<_> = cards.iter().map(|card| card.compose(look)).collect();
    let width = scenes.iter().map(|s| s.size.0 + margin).sum::<u32>() + margin;
    let height = scenes.iter().map(|s| s.size.1).max().unwrap_or(0) + margin * 2;
    let back = mix(look.theme.background, look.theme.foreground, 28);
    let mut rgb = Vec::new();
    for _ in 0..u64::from(width) * u64::from(height) {
        rgb.extend([back.r(), back.g(), back.b()]);
    }
    let mut left = margin;
    for scene in &scenes {
        blend(scene, look, &mut rgb, (width, left, margin));
        left += scene.size.0 + margin;
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&rgb))
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Draws `scene` over `rgb`, a picture `width` pixels wide, at `(left, top)`.
fn blend(scene: &Scene, look: &Look, rgb: &mut [u8], (width, left, top): (u32, u32, u32)) {
    let (scene_w, scene_h) = scene.size;
    let mut pixels = vec![0; index(scene_w, scene_h).saturating_mul(4)];
    Card::paint(scene, look, &mut pixels);
    let canvas = Canvas::new(&mut pixels, scene_w, scene_h);
    for y in 0..scene_h {
        for x in 0..scene_w {
            let Some([blue, green, red, alpha]) = canvas.pixel(x, y) else {
                continue;
            };
            let at = index(width, top + y) + index(left + x, 1);
            if let Some(under) = rgb.get_mut(at * 3..at * 3 + 3) {
                // The card's pixels are premultiplied.
                for (dst, src) in under.iter_mut().zip([red, green, blue]) {
                    let kept = u16::from(*dst) * u16::from(255 - alpha) / 255;
                    *dst = src.saturating_add(u8::try_from(kept).unwrap_or(u8::MAX));
                }
            }
        }
    }
}

fn index(a: u32, b: u32) -> usize {
    usize::try_from(u64::from(a) * u64::from(b)).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::card::Contents;

    #[test]
    fn a_picture_shows_every_card_on_the_backdrop() -> Result<(), Box<dyn std::error::Error>> {
        let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
        let look = look(Arc::new(TextRenderer::pixel_fallback()), theme);
        let card = Card::at_rest("A", Contents::Problem("no".to_owned()), Some(120));
        let bytes = picture(&[&card, &card], &look)?;
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
        let mut data = vec![0; reader.output_buffer_size().ok_or("too big")?];
        let info = reader.next_frame(&mut data)?;
        assert_eq!(info.width, (120 * 2 + 16 * 3) * 2);
        let pixel = |x: u32, y: u32| {
            let at = index(info.width, y) + index(x, 1);
            data.get(at * 3..at * 3 + 3).map(<[u8]>::to_vec)
        };
        let back = pixel(0, 0);
        let bg = theme.background;
        let inside = Some(vec![bg.r(), bg.g(), bg.b()]);
        // A rounded corner shows the backdrop; the middle of both cards does not.
        assert_eq!(pixel(32, 32), back);
        assert_ne!(back, inside);
        assert_eq!(pixel(32 + 120, 32 + 8), inside);
        assert_eq!(pixel(32 * 2 + 240 + 120, 32 + 8), inside);
        Ok(())
    }
}
