//! Sound as numbers: loudness, cutting silence away, and the WAV the recogniser reads.
//!
//! Everything here is 16 kHz mono 16-bit, what Whisper models take, and stays in memory.
//!
//! # Research
//! Energy-based endpointing with a noise floor taken from the quietest frames is the classic
//! method (Rabiner & Sambur, "An algorithm for determining the endpoints of isolated
//! utterances", 1975). `whisper.cpp`'s own `stream` example uses a simple energy test too. A
//! neural detector (Silero) would do better in loud rooms, at the price of another model.

use std::ops::Deref;

/// Sound that is overwritten when it is no longer needed, so that it does not linger in memory.
/// Its `Debug` output does not show it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Sound<T: Copy + Default>(Vec<T>);

impl<T: Copy + Default> Sound<T> {
    /// Room for `most` values. Within it nothing is ever moved, which would leave a copy behind.
    #[must_use]
    pub fn with_capacity(most: usize) -> Self {
        Self(Vec::with_capacity(most))
    }

    /// Adds `more` at the end.
    pub fn extend(&mut self, more: &[T]) {
        self.0.extend_from_slice(more);
    }
}

impl<T: Copy + Default> From<Vec<T>> for Sound<T> {
    fn from(sound: Vec<T>) -> Self {
        Self(sound)
    }
}

impl<T: Copy + Default> Deref for Sound<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T: Copy + Default> Drop for Sound<T> {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl<T: Copy + Default> std::fmt::Debug for Sound<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sound({} values)", self.0.len())
    }
}

/// Overwrites `sound`, also if nobody reads it afterwards.
pub fn wipe<T: Copy + Default>(sound: &mut [T]) {
    sound.fill(T::default());
    std::hint::black_box(sound);
}

/// Samples per second.
pub const RATE: usize = 16_000;

/// Samples in the 20 ms frames loudness is measured in.
const FRAME: usize = RATE / 50;

/// Loudness (RMS) below which nothing counts as speech, about -50 dBFS.
const QUIET: f32 = 100.0;

/// Frames louder than the threshold that make up at least a short word (100 ms).
const MIN_SPEECH_FRAMES: usize = 5;

/// Frames kept before and after the speech: soft consonants are quieter than the threshold.
const MARGIN_FRAMES: usize = 15;

/// The recogniser ignores anything under a second, so short words are followed by silence.
const MIN_SAMPLES: usize = RATE * 11 / 10;

/// The loudness (RMS) of `samples`, 0 to 32768.
fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let mean = (sum / samples.len() as f64).sqrt() as f32;
    mean
}

/// How full a level meter should be for `samples`, from 0 (-60 dBFS) to 1 (-10 dBFS): speech
/// at a normal distance is then around the middle.
#[must_use]
pub fn level(samples: &[i16]) -> f32 {
    let db = 20.0 * (rms(samples).max(1.0) / 32_768.0).log10();
    ((db + 60.0) / 50.0).clamp(0.0, 1.0)
}

/// Whether `samples` are all exactly zero. Even a silent room gives a real microphone some
/// noise; only a muted one sends nothing but zeros.
#[must_use]
pub fn is_dead(samples: &[i16]) -> bool {
    samples.iter().all(|s| *s == 0)
}

/// `samples` without the silence before and after the speech; `None` if nobody spoke.
#[must_use]
pub fn speech(samples: &[i16]) -> Option<&[i16]> {
    let loudness: Vec<f32> = samples.chunks(FRAME).map(rms).collect();
    let mut sorted = loudness.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted.get(sorted.len() / 5).copied()?;
    let loudest = sorted.last().copied()?;
    // Speech rises and falls; a fan or a hum does not.
    if loudest < QUIET || loudest < floor * 2.0 {
        return None;
    }
    // Someone who talks without a pause leaves no quiet frames to measure the room by.
    let threshold = (floor * 3.0).min(loudest / 3.0).max(QUIET);
    let loud = || {
        loudness
            .iter()
            .enumerate()
            .filter(|(_, l)| **l >= threshold)
            .map(|(i, _)| i)
    };
    if loud().count() < MIN_SPEECH_FRAMES {
        return None;
    }
    let first = loud().next()?.saturating_sub(MARGIN_FRAMES);
    let last = loud().next_back()? + MARGIN_FRAMES + 1;
    samples.get(first * FRAME..(last * FRAME).min(samples.len()))
}

/// `samples` as a WAV file, at least 1.1 seconds long.
#[must_use]
pub fn wav(samples: &[i16]) -> Sound<u8> {
    let missing = MIN_SAMPLES.saturating_sub(samples.len());
    let data = u32::try_from((samples.len() + missing) * 2).unwrap_or(u32::MAX - 36);
    let rate = u32::try_from(RATE).unwrap_or(16_000);
    let mut out = Vec::with_capacity(44 + (samples.len() + missing) * 2);
    out.extend(b"RIFF");
    out.extend((data + 36).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    // PCM, one channel.
    out.extend([1, 0, 1, 0]);
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    // Two bytes per frame, 16 bits per sample.
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out.resize(out.len() + missing * 2, 0);
    out.into()
}

#[cfg(test)]
pub(in crate::chat) mod tests {
    use super::*;

    /// `ms` milliseconds of a wobbling tone (`loud`) or of faint noise.
    pub fn sound(ms: usize, amplitude: f32) -> Vec<i16> {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        (0..RATE * ms / 1000)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let wobble = 0.45_f32.mul_add((t * 25.0).sin(), 0.55);
                ((t * 1400.0).sin() * amplitude * wobble) as i16
            })
            .collect()
    }

    /// A steady hum.
    fn hum(ms: usize, amplitude: f32) -> Vec<i16> {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        (0..RATE * ms / 1000)
            .map(|i| ((i as f32 * 0.4).sin() * amplitude) as i16)
            .collect()
    }

    #[test]
    fn silence_around_speech_is_cut_with_a_margin() {
        let whole = [hum(1500, 30.0), sound(1000, 6000.0), hum(2000, 30.0)].concat();
        let cut = speech(&whole).map_or(0, <[i16]>::len);
        let secs = |n: usize| n * 1000 / RATE;
        assert!((1300..=1700).contains(&secs(cut)), "{} ms", secs(cut));
        // Quiet speech in a noisy room.
        let whole = [hum(1500, 200.0), sound(1000, 1800.0), hum(1500, 200.0)].concat();
        let cut = speech(&whole).map_or(0, <[i16]>::len);
        assert!((1200..=1700).contains(&secs(cut)), "{} ms", secs(cut));
        // Nothing but speech stays whole.
        let whole = sound(3000, 6000.0);
        assert!(secs(speech(&whole).map_or(0, <[i16]>::len)) > 2800);
    }

    #[test]
    fn silence_hum_and_clicks_are_not_speech() {
        for quiet in [
            Vec::new(),
            vec![0; RATE],
            hum(2000, 40.0),
            hum(2000, 3000.0),
            [hum(1000, 20.0), sound(40, 9000.0), hum(1000, 20.0)].concat(),
        ] {
            assert_eq!(speech(&quiet), None, "{} samples", quiet.len());
        }
    }

    #[test]
    fn the_meter_covers_speech() {
        assert!(level(&[0; 320]) < 0.001);
        assert!(level(&[]) < 0.001);
        assert!((0.3..0.95).contains(&level(&sound(100, 3000.0))));
        assert!(level(&[i16::MIN; 320]) > 0.999);
        assert!(is_dead(&[0, 0]) && !is_dead(&[0, 1]));
    }

    #[test]
    fn the_wav_header_matches_its_samples() {
        let long = vec![258_i16; RATE * 2];
        let file = wav(&long);
        let word = |at: usize| {
            file.get(at..at + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)
        };
        assert_eq!(file.len(), 44 + RATE * 4);
        assert_eq!(word(4), u32::try_from(file.len() - 8).ok());
        assert_eq!(word(24), Some(16_000));
        assert_eq!(word(28), Some(32_000));
        assert_eq!(word(40), u32::try_from(RATE * 4).ok());
        assert_eq!(file.get(44..48), Some([2, 1, 2, 1].as_slice()));
        assert_eq!(wav(&[7; 100]).len(), 44 + MIN_SAMPLES * 2, "padded");
    }
}
