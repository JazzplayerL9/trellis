//! Draws the lock card into a PNG file, as after a wrong password. It locks nothing.
//!
//! ```text
//! cargo run -p trellis-lock --example lock_card -- card.png
//! ```

use std::error::Error;
use std::fs::File;

use trellis_draw::Color32;
use trellis_draw::text::TextRenderer;
use trellis_lock::ResolvedTheme;
use trellis_lock::lock_screen::{LockUiState, render_lock_surface_bgra};
use trellis_proto::config::ThemeConfig;

const SIZE: (u32, u32) = (640, 360);

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: lock_card FILE.png")?;
    let theme = ResolvedTheme::from_config(&ThemeConfig::default());
    let text = TextRenderer::system("sans-serif");
    let mut card = LockUiState::new("someone", None);
    card.apply_auth_result(Err("Wrong password".to_owned()));

    let (width, height) = SIZE;
    let mut pixels = vec![0; usize::try_from(width * height * 4)?];
    render_lock_surface_bgra(&mut pixels, (width, height, 1), &theme, &card, &text);

    // `[B, G, R, A]` to the `[R, G, B, A]` of a PNG.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [b, g, r, a] = *pixel;
        *pixel = Color32::from_rgba_premultiplied(r, g, b, a).to_srgba_unmultiplied();
    }
    let mut encoder = png::Encoder::new(File::create(path)?, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
