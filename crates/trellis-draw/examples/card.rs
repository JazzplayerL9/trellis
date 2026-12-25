//! Draws a small card with the system's font and saves it as a PNG file.
//!
//! ```text
//! cargo run -p trellis-draw --example card -- card.png
//! ```

use std::error::Error;
use std::fs::File;

use trellis_draw::Color32;
use trellis_draw::canvas::Canvas;
use trellis_draw::text::{TextRenderer, font_px};

const WIDTH: u32 = 360;
const HEIGHT: u32 = 96;

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: card FILE.png")?;
    let paper = Color32::from_rgb(0x1c, 0x20, 0x1d);
    let ink = Color32::from_rgb(0xe6, 0xeb, 0xe4);

    // The same bytes could be a Wayland buffer.
    let mut pixels = vec![0; usize::try_from(WIDTH * HEIGHT * 4)?];
    let mut canvas = Canvas::new(&mut pixels, WIDTH, HEIGHT);
    canvas.fill_rounded_rect(0, 0, WIDTH, HEIGHT, 16.0, paper);

    let text = TextRenderer::system("sans-serif");
    for (line, points, top) in [
        ("Printer", 15.0, 14),
        ("The first layer is done.", 11.0, 50),
    ] {
        let size = font_px(points, 1); // 1: the scale of the output
        let baseline = text.metrics(size).centered_baseline(top, 30);
        let line = text.ellipsize(line, size, WIDTH - 48);
        text.draw(&mut canvas, 24, baseline, &line, size, ink);
    }

    // `[B, G, R, A]`, premultiplied, to the `[R, G, B, A]` of a PNG.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [b, g, r, a] = *pixel;
        *pixel = Color32::from_rgba_premultiplied(r, g, b, a).to_srgba_unmultiplied();
    }
    let mut encoder = png::Encoder::new(File::create(path)?, WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
