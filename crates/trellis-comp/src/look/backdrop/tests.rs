//! Backdrop generation, wallpaper decoding and limits.

use super::*;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

const JPEG: &[u8] = include_bytes!("red_blue.jpg");

pub(super) fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("trellis-backdrop-{}-{name}", std::process::id()))
}

/// A `width` x 2 PNG whose left half is red and right half blue.
pub(super) fn png_bytes(width: u32, color: png::ColorType) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width, 2);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    let mut data = Vec::new();
    for _ in 0..2 {
        for x in 0..width {
            let red = x < width / 2;
            match color {
                png::ColorType::Rgba => data.extend(if red {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 0]
                }),
                _ => data.extend(if red { [255, 0, 0] } else { [0, 0, 255] }),
            }
        }
    }
    writer.write_image_data(&data)?;
    writer.finish()?;
    Ok(out)
}

fn load(name: &str, bytes: &[u8], w: u32, h: u32) -> Result<Framebuffer, String> {
    let path = temp(name);
    std::fs::write(&path, bytes).map_err(|err| err.to_string())?;
    let result = load_wallpaper(&path, None, w, h);
    let _ = std::fs::remove_file(&path);
    result
}

pub(super) const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

#[test]
fn gradient_is_quiet_opaque_and_repeatable() {
    let theme = ThemeConfig::default();
    let fb = gradient(320, 200, &theme);
    let (pixels, _) = fb.as_rgba().as_chunks::<4>();
    assert!(pixels.iter().all(|p| p[3] == 255));
    // Dark enough that text and borders stand out, yet not flat.
    let greens: Vec<u8> = pixels.iter().map(|p| p[1]).collect();
    let (min, max) = (greens.iter().min(), greens.iter().max());
    assert!(max.is_some_and(|&m| m < 90), "too bright: {max:?}");
    assert!(max.zip(min).is_some_and(|(a, b)| a - b > 15), "flat");
    assert_eq!(fb.as_rgba(), gradient(320, 200, &theme).as_rgba());
}

#[test]
fn png_covers_the_output_and_crops_the_sides() -> TestResult {
    // 8x2 (4:1) onto 4x2 (2:1): scale 1, two columns cut from each side.
    let fb = load("cover.png", &png_bytes(8, png::ColorType::Rgb)?, 4, 2)?;
    assert_eq!(fb.get_pixel(0, 0), Some(rgb(255, 0, 0)));
    assert_eq!(fb.get_pixel(1, 1), Some(rgb(255, 0, 0)));
    assert_eq!(fb.get_pixel(2, 0), Some(rgb(0, 0, 255)));
    assert_eq!(fb.get_pixel(3, 1), Some(rgb(0, 0, 255)));
    // Shrunk to one pixel: the average of what is covered.
    let one = load("one.png", &png_bytes(2, png::ColorType::Rgb)?, 1, 1)?;
    assert_eq!(one.get_pixel(0, 0), Some(rgb(128, 0, 128)));
    Ok(())
}

#[test]
fn transparent_png_is_shown_over_black() -> TestResult {
    let fb = load("alpha.png", &png_bytes(4, png::ColorType::Rgba)?, 4, 2)?;
    assert_eq!(fb.get_pixel(0, 0), Some(rgb(255, 0, 0)));
    assert_eq!(fb.get_pixel(3, 0), Some(rgb(0, 0, 0)));
    Ok(())
}

#[test]
fn jpeg_decodes() -> TestResult {
    let fb = load("photo.jpg", JPEG, 64, 32)?;
    let left = fb.get_pixel(8, 16).ok_or("left")?;
    let right = fb.get_pixel(56, 16).ok_or("right")?;
    assert!(left.r > 180 && left.b < 70, "{left:?}");
    assert!(right.b > 180 && right.r < 70, "{right:?}");
    Ok(())
}

#[test]
fn unusable_files_are_refused_with_a_reason() -> TestResult {
    let mut cut = png_bytes(8, png::ColorType::Rgb)?;
    cut.truncate(cut.len() / 2);
    let cases: [(&str, &[u8]); 5] = [
        ("empty.png", &[]),
        ("text.png", b"hello"),
        ("cut.png", &cut),
        ("cut.jpg", JPEG.get(..40).ok_or("short jpeg")?),
        ("magic.jpg", &[0xff, 0xd8]),
    ];
    for (name, bytes) in cases {
        assert!(load(name, bytes, 8, 8).is_err(), "{name} accepted");
    }
    assert!(load_wallpaper(Path::new("/nonexistent/x.png"), None, 8, 8).is_err());
    assert!(load_wallpaper(&std::env::temp_dir(), None, 8, 8).is_err());
    Ok(())
}

#[test]
fn size_limits_are_exact() {
    assert!(check_size(MAX_WALLPAPER_SIDE, 1).is_ok());
    assert!(check_size(MAX_WALLPAPER_SIDE + 1, 1).is_err());
    assert!(check_size(10_000, 4_000).is_ok());
    assert!(check_size(10_000, 4_001).is_err());
    assert!(check_size(0, 5).is_err());
}

/// A picture whose row `y` (counted from `first`) is the gray `y * 10`, so a row can be told by
/// its color.
fn rows(width: u32, height: u32, first: u32) -> Picture {
    let rgb = (first..first + height)
        .flat_map(|y| {
            let gray = u8::try_from(y * 10).unwrap_or(0);
            (0..width).flat_map(move |_| [gray; 3])
        })
        .collect();
    Picture { width, height, rgb }
}

#[test]
fn two_crops_of_a_scene_line_up() -> TestResult {
    // The same scene, 24 wide: all 20 rows of it, and without the outer two on each side.
    let (tall, short) = (rows(24, 20, 0), rows(24, 16, 2));
    // On a 24x16 output the short one fits exactly; the tall one must not shrink to fit.
    let a = short.cover(24, 16, Some((24, 20)))?;
    let b = tall.cover(24, 16, Some((24, 16)))?;
    assert_eq!(a.as_rgba(), b.as_rgba());
    assert_eq!(a.get_pixel(0, 0), Some(rgb(20, 20, 20)));
    // Enlarged for an output of another shape, too.
    let a = short.cover(60, 48, Some((24, 20)))?;
    let b = tall.cover(60, 48, Some((24, 16)))?;
    assert_eq!(a.as_rgba(), b.as_rgba());
    // Alone, or beside an unrelated picture, each shows as much of itself as it can.
    let alone = tall.cover(18, 15, None)?;
    assert_eq!(
        alone.as_rgba(),
        tall.cover(18, 15, Some((30, 16)))?.as_rgba()
    );
    assert_eq!(alone.get_pixel(0, 0).map(|p| p.r < 10), Some(true));
    assert_ne!(
        alone.as_rgba(),
        tall.cover(18, 15, Some((24, 16)))?.as_rgba()
    );
    Ok(())
}

/// A PNG of two rows, brighter to the right.
fn ramp(width: u8) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, u32::from(width), 2);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let row: Vec<u8> = (0..width).map(|x| x * 30).collect();
    let mut writer = enc.write_header()?;
    writer.write_image_data(&row.repeat(2))?;
    writer.finish()?;
    Ok(out)
}

#[test]
fn a_partner_is_read_from_its_file_and_may_be_missing() -> TestResult {
    let (wide, narrow) = (temp("wide.png"), temp("narrow.png"));
    std::fs::write(&wide, ramp(8)?)?;
    std::fs::write(&narrow, ramp(4)?)?;
    // On 8x2 the wide one fits as it is, but the narrow one must be doubled, so both are: the
    // wide one then starts at its third column.
    let with = load_wallpaper(&wide, Some(&narrow), 8, 2);
    let without = load_wallpaper(&wide, None, 8, 2);
    let missing = load_wallpaper(&wide, Some(Path::new("/nonexistent/x.png")), 8, 2);
    let _ = (std::fs::remove_file(&wide), std::fs::remove_file(&narrow));
    let (with, without) = (with?, without?);
    assert_eq!(missing?.as_rgba(), without.as_rgba());
    assert_eq!(without.get_pixel(0, 0), Some(rgb(0, 0, 0)));
    let first = with.get_pixel(0, 0).ok_or("pixel")?.r;
    assert!((45..=75).contains(&first), "{first}");
    assert_eq!(picture_size(JPEG).map(|(w, h)| w > 0 && h > 0), Some(true));
    assert_eq!(picture_size(b"text"), None);
    Ok(())
}
