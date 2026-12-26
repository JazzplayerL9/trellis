//! The robot effect alone: no speech model, no settings, no sound card.
//!
//! Takes raw mono samples (16 bit, 24 kHz) from stdin and writes them changed to stdout, as the
//! voice named on the command line would sound:
//!
//! ```sh
//! ffmpeg -i speech.wav -f s16le -ac 1 -ar 24000 - \
//!   | cargo run -p trellis-speak --no-default-features --features profiles --example robot_effect -- lab \
//!   | ffmpeg -f s16le -ac 1 -ar 24000 -i - robot.wav
//! ```

use std::io::{Read as _, Write as _};

use trellis_speak::effect::Effect;
use trellis_speak::voices::Voices;

const RATE: usize = 24_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let name = std::env::args().nth(1).unwrap_or_else(|| "lab".to_owned());
    let voice = Voices::default().find(&name)?;
    let mut bytes = Vec::new();
    std::io::stdin().lock().read_to_end(&mut bytes)?;
    let pairs = bytes.as_chunks::<2>().0.iter();
    let mut samples: Vec<f32> = pairs
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
        .collect();
    Effect::default().apply(&mut samples, RATE, voice.profile.effect());
    #[allow(clippy::cast_possible_truncation)] // clamped by the conversion
    let changed = samples.iter().map(|sample| (sample * 32_767.0) as i16);
    let bytes: Vec<u8> = changed.flat_map(i16::to_le_bytes).collect();
    std::io::stdout().lock().write_all(&bytes)?;
    Ok(())
}
