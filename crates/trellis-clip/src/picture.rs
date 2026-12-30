//! Small copies of pictures for the list.
//!
//! The keeper makes them itself, so that a whole picture never leaves it for a window that
//! shows it the size of a stamp. PNG only: it is what programs offer for a copied picture. Rows
//! are read one at a time and averaged, so a large picture never lies in memory unpacked.

use zeroize::Zeroizing;

/// The most pixels unpacked for a small copy (an 8K screen has 33 million).
const MAX_PIXELS: u64 = 40_000_000;

/// A small picture: rows of blue, green, red and alpha, premultiplied.
pub struct Small {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixels.
    pub bgra: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Small {
    /// Never the pixels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Small")
            .field(&(self.width, self.height))
            .finish()
    }
}

/// `(width, height)` within a square of `side`, in the same proportion and never larger.
fn fit((width, height): (u32, u32), side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= side {
        return (width, height);
    }
    let scaled = |length: u32| {
        let length = u64::from(length).saturating_mul(u64::from(side)) / u64::from(longest);
        u32::try_from(length).unwrap_or(side).max(1)
    };
    (scaled(width), scaled(height))
}

/// Blue, green, red and alpha of one pixel with these `channels`, premultiplied.
fn premultiplied(pixel: &[u8]) -> Option<[u64; 4]> {
    let [red, green, blue, alpha] = match *pixel {
        [grey] => [grey, grey, grey, 255],
        [grey, alpha] => [grey, grey, grey, alpha],
        [red, green, blue] => [red, green, blue, 255],
        [red, green, blue, alpha] => [red, green, blue, alpha],
        _ => return None,
    };
    let alpha = u64::from(alpha);
    let part = |colour: u8| (u64::from(colour).saturating_mul(alpha)) / 255;
    Some([part(blue), part(green), part(red), alpha])
}

/// Which of `to` places the place `at` of `from` falls into.
fn place(at: usize, from: u32, to: u32) -> usize {
    let at = u64::try_from(at).unwrap_or(u64::MAX);
    let place = at.saturating_mul(u64::from(to)) / u64::from(from.max(1));
    usize::try_from(place).unwrap_or(usize::MAX)
}

/// A copy of the PNG picture `png` that fits a square of `longest` pixels. `None` for anything
/// that is not a whole PNG, is interlaced, or is too large.
#[must_use]
pub fn small_copy(png: &[u8], longest: u32) -> Option<Small> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let size = (info.width, info.height);
    let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
    if longest == 0 || pixels == 0 || pixels > MAX_PIXELS || info.interlaced {
        return None;
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight {
        return None;
    }
    let channels = color.samples();
    let (width, height) = fit(size, longest);
    let across = usize::try_from(width).ok()?;
    let mut bgra = crate::shield::buffer(
        across
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?,
    );
    // Per place of the current row: the sum of its pixels, and how many they are.
    let mut sums = Zeroizing::new(vec![[0_u64; 5]; across]);
    let mut finish = |sums: &mut Vec<[u64; 5]>| {
        for sum in sums.iter_mut() {
            let [blue, green, red, alpha, count] = std::mem::take(sum);
            for total in [blue, green, red, alpha] {
                bgra.push(u8::try_from(total / count.max(1)).unwrap_or(u8::MAX));
            }
        }
    };
    let (mut at, mut current) = (0_usize, 0_usize);
    while let Some(row) = reader.next_row().ok()? {
        let target = place(at, size.1, height);
        if target != current {
            finish(&mut sums);
            current = target;
        }
        for (x, pixel) in row.data().chunks_exact(channels).enumerate() {
            let sum = sums.get_mut(place(x, size.0, width))?;
            let parts = premultiplied(pixel)?.into_iter().chain([1]);
            for (total, part) in sum.iter_mut().zip(parts) {
                *total = total.saturating_add(part);
            }
        }
        at = at.saturating_add(1);
    }
    finish(&mut sums);
    let whole = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?;
    (u64::try_from(bgra.len()) == Ok(whole)).then_some(Small {
        width,
        height,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn png_of(
        size: (u32, u32),
        color: png::ColorType,
        data: &[u8],
    ) -> Result<Vec<u8>, png::EncodingError> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, size.0, size.1);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(data)?;
        Ok(out)
    }

    #[test]
    fn a_large_picture_is_averaged_and_keeps_its_proportion() -> TestResult {
        // Left half red, right half blue, 40 by 20.
        let row: Vec<u8> = (0..40)
            .flat_map(|x| if x < 20 { [255, 0, 0] } else { [0, 0, 255] })
            .collect();
        let png = png_of((40, 20), png::ColorType::Rgb, &row.repeat(20))?;
        let small = small_copy(&png, 4).ok_or("no copy")?;
        assert_eq!((small.width, small.height), (4, 2));
        let (red, blue) = ([0, 0, 255, 255], [255, 0, 0, 255]);
        assert_eq!(*small.bgra, [red, red, blue, blue].concat().repeat(2));
        // An odd middle column is a mix.
        let small = small_copy(&png, 1).ok_or("no copy")?;
        assert_eq!(*small.bgra, [127, 0, 127, 255]);
        Ok(())
    }

    #[test]
    fn a_small_one_stays_as_it_is_in_every_colour_type() -> TestResult {
        use png::ColorType::{Grayscale, GrayscaleAlpha, Rgba};
        for (color, data, expected) in [
            (Grayscale, vec![9], [9, 9, 9, 255]),
            (GrayscaleAlpha, vec![255, 128], [128, 128, 128, 128]),
            (Rgba, vec![255, 0, 0, 51], [0, 0, 51, 51]),
        ] {
            let small = small_copy(&png_of((1, 1), color, &data)?, 192).ok_or("no copy")?;
            assert_eq!(*small.bgra, expected);
        }
        Ok(())
    }

    #[test]
    fn broken_and_oversized_pictures_make_none() -> TestResult {
        let whole = png_of((8, 8), png::ColorType::Grayscale, &[7; 64])?;
        assert!(small_copy(&whole, 4).is_some());
        assert!(small_copy(&whole, 0).is_none());
        assert!(small_copy(whole.get(..whole.len() / 2).unwrap_or_default(), 4).is_none());
        assert!(small_copy(b"GIF89a", 4).is_none());
        assert!(small_copy(b"", 4).is_none());
        // Only the head says how large it is; nothing is unpacked.
        let mut huge = Vec::new();
        png::Encoder::new(&mut huge, 60_000, 60_000).write_header()?;
        assert!(small_copy(&huge, 4).is_none());
        Ok(())
    }

    #[test]
    fn very_long_pictures_keep_one_pixel_across() {
        assert_eq!(fit((10_000, 1), 192), (192, 1));
        assert_eq!(fit((1, 10_000), 192), (1, 192));
        assert_eq!(fit((192, 100), 192), (192, 100));
        assert_eq!(fit((3840, 2400), 192), (192, 120));
    }
}
