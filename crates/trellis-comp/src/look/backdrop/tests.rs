//! Backdrop generation, wallpaper decoding and limits.

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JPEG: &[u8] = include_bytes!("red_blue.jpg");

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("trellis-backdrop-{}-{name}", std::process::id()))
}

/// A `width` x 2 PNG whose left half is red and right half blue.
fn png_bytes(width: u32, color: png::ColorType) -> Result<Vec<u8>, png::EncodingError> {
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
    let result = load_wallpaper(&path, w, h);
    let _ = std::fs::remove_file(&path);
    result
}

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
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
fn frame_is_made_once_and_again_when_something_changes() {
    let backdrop = Backdrop::default();
    let mut theme = ThemeConfig::default();
    let first = backdrop.frame(64, 40, &theme);
    assert!(Arc::ptr_eq(&first, &backdrop.frame(64, 40, &theme)));
    assert!(!Arc::ptr_eq(&first, &backdrop.frame(64, 41, &theme)));
    let before = backdrop.frame(64, 40, &theme);
    theme.accent = "#ff0000".to_owned();
    assert!(!Arc::ptr_eq(&before, &backdrop.frame(64, 40, &theme)));
    // Unrelated keys do not repaint.
    let same = backdrop.frame(64, 40, &theme);
    theme.border_px = 7;
    assert!(Arc::ptr_eq(&same, &backdrop.frame(64, 40, &theme)));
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
    assert!(load_wallpaper(Path::new("/nonexistent/x.png"), 8, 8).is_err());
    assert!(load_wallpaper(&std::env::temp_dir(), 8, 8).is_err());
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

#[test]
fn wallpaper_replaces_the_gradient_when_ready() -> TestResult {
    let path = temp("ready.png");
    std::fs::write(&path, png_bytes(8, png::ColorType::Rgb)?)?;
    let theme = ThemeConfig {
        wallpaper: path.to_str().map(str::to_owned),
        ..ThemeConfig::default()
    };
    let backdrop = Backdrop::default();
    let gradient = backdrop.frame(8, 2, &theme);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !backdrop.poll() {
        assert!(std::time::Instant::now() < deadline, "never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(&path);
    let picture = backdrop.frame(8, 2, &theme);
    assert!(!Arc::ptr_eq(&gradient, &picture));
    assert_eq!(picture.get_pixel(0, 0), Some(rgb(255, 0, 0)));
    // Loaded once: nothing more to report, and the file is not needed again.
    assert!(!backdrop.poll());
    assert!(Arc::ptr_eq(&picture, &backdrop.frame(8, 2, &theme)));
    Ok(())
}
