//! Images for the model: RGBA buffers, box-filter downscaling and PNG encoding.
//!
//! Screenshots arrive at the output's physical size (3000x2000 on a `HiDPI` laptop). The model
//! looks at images no larger than about 1568 pixels on the long edge, so they are scaled first:
//! an area-averaging (box) filter, which is what downscaling by a non-integer factor needs to
//! keep text legible without ringing. PNG encoding reuses `trellis-shot`'s encoder.

/// Tightly packed RGBA8 rows, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

impl Rgba {
    /// An image of one colour.
    #[must_use]
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let count = usize::try_from(u64::from(width) * u64::from(height)).unwrap_or(0);
        Self {
            width,
            height,
            pixels: rgba.repeat(count),
        }
    }

    fn pixel(&self, x: u32, y: u32) -> Option<&[u8]> {
        let index =
            usize::try_from((u64::from(y) * u64::from(self.width) + u64::from(x)) * 4).ok()?;
        self.pixels.get(index..index.checked_add(4)?)
    }
}

impl From<trellis_shot::Image> for Rgba {
    fn from(image: trellis_shot::Image) -> Self {
        Self {
            width: image.width,
            height: image.height,
            pixels: image.rgba,
        }
    }
}

/// The size `(width, height)` scaled so the long edge is at most `max_edge`, keeping the
/// aspect ratio (each side at least 1). Images already small enough keep their size.
#[must_use]
pub fn fitted_size(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_edge || long == 0 {
        return (width, height);
    }
    let scale = |side: u32| {
        let scaled =
            (u64::from(side) * u64::from(max_edge) + u64::from(long) / 2) / u64::from(long);
        u32::try_from(scaled).unwrap_or(max_edge).max(1)
    };
    (scale(width), scale(height))
}

/// `image` scaled down (never up) so its long edge is at most `max_edge`, by averaging each
/// destination pixel's source area.
#[must_use]
pub fn scale_to_fit(image: &Rgba, max_edge: u32) -> Rgba {
    let (width, height) = fitted_size(image.width, image.height, max_edge);
    if (width, height) == (image.width, image.height) {
        return image.clone();
    }
    let mut pixels =
        Vec::with_capacity(usize::try_from(u64::from(width) * u64::from(height) * 4).unwrap_or(0));
    // Source span of destination cell `d` along an axis of `src` pixels scaled to `dst`.
    let span = |d: u32, src: u32, dst: u32| {
        let start = u64::from(d) * u64::from(src) / u64::from(dst);
        let end = (u64::from(d) + 1) * u64::from(src) / u64::from(dst);
        let start = u32::try_from(start).unwrap_or(src);
        let end = u32::try_from(end)
            .unwrap_or(src)
            .max(start.saturating_add(1))
            .min(src);
        start..end
    };
    for y in 0..height {
        let rows = span(y, image.height, height);
        for x in 0..width {
            let cols = span(x, image.width, width);
            let mut sum = [0_u64; 4];
            let mut count = 0_u64;
            for sy in rows.clone() {
                for sx in cols.clone() {
                    if let Some(px) = image.pixel(sx, sy) {
                        for (total, channel) in sum.iter_mut().zip(px) {
                            *total += u64::from(*channel);
                        }
                        count += 1;
                    }
                }
            }
            for total in sum {
                let mean = total.checked_div(count).unwrap_or(0);
                pixels.push(u8::try_from(mean).unwrap_or(u8::MAX));
            }
        }
    }
    Rgba {
        width,
        height,
        pixels,
    }
}

/// An encoded PNG file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Png(Vec<u8>);

impl Png {
    /// Encodes `image` as an RGBA PNG.
    ///
    /// # Errors
    /// The encoder's message if the buffer does not match its size.
    pub fn encode(image: &Rgba) -> Result<Self, String> {
        let shot = trellis_shot::Image {
            width: image.width,
            height: image.height,
            rgba: image.pixels.clone(),
        };
        let mut bytes = Vec::new();
        trellis_shot::write_png(&shot, &mut bytes).map_err(|e| e.to_string())?;
        Ok(Self(bytes))
    }

    /// The file's bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_keeps_aspect_and_never_upscales() {
        assert_eq!(fitted_size(3000, 2000, 1568), (1568, 1045));
        assert_eq!(fitted_size(2000, 3000, 1568), (1045, 1568));
        assert_eq!(fitted_size(800, 600, 1568), (800, 600));
        assert_eq!(fitted_size(10_000, 1, 1568), (1568, 1));
        assert_eq!(fitted_size(0, 0, 1568), (0, 0));
    }

    #[test]
    fn downscaling_averages_each_source_area() {
        // Left half black, right half white, 4x2 → 2x1: one black and one white pixel.
        let mut image = Rgba::filled(4, 2, [0, 0, 0, 255]);
        for y in 0..2_usize {
            for x in 2..4_usize {
                let i = (y * 4 + x) * 4;
                if let Some(px) = image.pixels.get_mut(i..i + 4) {
                    px.copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        let small = scale_to_fit(&image, 2);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.pixels, [0, 0, 0, 255, 255, 255, 255, 255]);

        // A 2x1 checker averaged into 1 pixel is mid-grey.
        let mut checker = Rgba::filled(2, 1, [0, 0, 0, 255]);
        if let Some(px) = checker.pixels.get_mut(4..8) {
            px.copy_from_slice(&[200, 100, 50, 255]);
        }
        assert_eq!(scale_to_fit(&checker, 1).pixels, [100, 50, 25, 255]);
    }

    #[test]
    fn encodes_a_png() -> Result<(), String> {
        let png = Png::encode(&Rgba::filled(3, 2, [1, 2, 3, 255]))?;
        assert_eq!(png.bytes().get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
        Ok(())
    }
}
