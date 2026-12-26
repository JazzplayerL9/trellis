//! An optional effect for voices that are not meant to sound alive.
//!
//! Speech models put feeling into the melody of a sentence. Flattening it takes the feeling out
//! and leaves the words: the voice is cut into single periods, which are put back at even
//! distances (pitch-synchronous overlap-add). Each period keeps its shape, so the voice keeps its
//! size and only the melody goes. A shift of the whole sound would change both, and sounds bad.
//! `metal` adds two short echoes, too close to be heard as such, and `chorus` two copies that
//! drift slightly. With everything at 0 the samples are not touched at all.
//!
//! # Research
//! E. Moulines and F. Charpentier, "Pitch-synchronous waveform processing techniques for
//! text-to-speech synthesis" (1990); M. R. Schroeder, "Natural sounding artificial reverberation"
//! (1962) for the comb filters. Written from the papers' descriptions, without other code.

use crate::pitch::{Track, similarity, track};

/// How much of each part, all from 0 (off) to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Amount {
    /// 0 leaves the melody, 1 speaks on one note.
    pub flatness: f32,
    /// Metallic resonance.
    pub metal: f32,
    /// A second and third voice, very close to the first.
    pub chorus: f32,
}

impl Amount {
    /// Whether there is nothing to do.
    #[must_use]
    pub fn is_off(&self) -> bool {
        [self.flatness, self.metal, self.chorus]
            .iter()
            .all(|a| *a <= 0.0)
    }
}

/// The effect, and the note this voice speaks on, which stays the same from piece to piece.
#[derive(Debug, Clone, Default)]
pub struct Effect {
    level: Option<f32>,
}

/// A moment at which a period begins, and whether it belongs to a voiced sound.
#[derive(Debug, Clone, Copy)]
struct Mark {
    at: usize,
    voiced: bool,
}

impl Effect {
    /// Changes `samples` by `amount`. Length, and loudness on average, stay the same.
    pub fn apply(&mut self, samples: &mut [f32], rate: usize, amount: Amount) {
        let unit = |a: f32| {
            if a.is_finite() {
                a.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let amount = Amount {
            flatness: unit(amount.flatness),
            metal: unit(amount.metal),
            chorus: unit(amount.chorus),
        };
        if amount.is_off() || samples.is_empty() || rate < 8000 {
            return;
        }
        let before = power(samples);
        if amount.flatness > 0.0 {
            self.flatten(samples, rate, amount.flatness);
        }
        if amount.metal > 0.0 {
            resonate(samples, rate, amount.metal);
        }
        if amount.chorus > 0.0 {
            chorus(samples, rate, amount.chorus);
        }
        let after = power(samples);
        if after > 0.0 {
            let gain = (before / after).sqrt();
            for sample in samples.iter_mut() {
                *sample = soft_limit(*sample * gain);
            }
        }
    }

    fn flatten(&mut self, samples: &mut [f32], rate: usize, flatness: f32) {
        let pitch = track(samples, rate);
        let Some(median) = pitch.median() else {
            return;
        };
        let level = *self.level.get_or_insert(median);
        let marks = marks(samples, &pitch, rate);
        let mut out = vec![0.0_f32; samples.len()];
        let mut weight = vec![0.0_f32; samples.len()];
        for (from, to) in placed(&marks, &pitch, level, flatness) {
            add_period(samples, &marks, from, to, &mut out, &mut weight);
        }
        for ((sample, new), weight) in samples.iter_mut().zip(out).zip(weight) {
            *sample = new / weight.max(0.5);
        }
    }
}

/// Leaves quiet samples alone and rounds off what would be louder than full scale.
fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.8;
    const ROOM: f32 = 0.17;
    let over = sample.abs() - KNEE;
    if over <= 0.0 {
        return sample;
    }
    sample.signum() * ROOM.mul_add((over / ROOM).tanh(), KNEE)
}

#[allow(clippy::cast_precision_loss)]
fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32
}

/// Where the periods of `samples` begin; between voiced sounds, evenly spaced moments.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn marks(samples: &[f32], pitch: &Track, rate: usize) -> Vec<Mark> {
    let even = rate / 200;
    let mut marks = vec![Mark {
        at: 0,
        voiced: false,
    }];
    let mut at = 0;
    while at < samples.len() {
        let Some(period) = pitch.at(at) else {
            at += 1;
            continue;
        };
        // The first mark of a voiced stretch is its highest point within one period.
        let whole = period as usize;
        let first = at + highest(samples.get(at..at + whole).unwrap_or_default());
        fill(&mut marks, first, even);
        let mut here = first;
        marks.push(Mark {
            at: here,
            voiced: true,
        });
        while let Some(next) = next_mark(samples, pitch, here) {
            marks.push(Mark {
                at: next,
                voiced: true,
            });
            here = next;
        }
        at = here + 1;
        while at < samples.len() && at < here + whole {
            at += 1;
        }
    }
    fill(&mut marks, samples.len(), even);
    marks.push(Mark {
        at: samples.len(),
        voiced: false,
    });
    marks
}

fn highest(samples: &[f32]) -> usize {
    let all = samples.iter().enumerate();
    all.max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(n, _)| n)
}

/// Adds unvoiced marks between the last one and `end`.
fn fill(marks: &mut Vec<Mark>, end: usize, even: usize) {
    let start = marks.last().map_or(0, |m| m.at);
    let gap = end.saturating_sub(start);
    let parts = gap / even.max(1);
    for n in 1..parts {
        marks.push(Mark {
            at: start + gap * n / parts,
            voiced: false,
        });
    }
}

/// The mark one period after `here`: where the sound is most like it is at `here`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn next_mark(samples: &[f32], pitch: &Track, here: usize) -> Option<usize> {
    let period = pitch.at(here)?;
    pitch.at(here + period as usize)?;
    let half = (period * 0.5) as usize;
    let (from, to) = ((period * 0.85) as usize, (period * 1.15) as usize);
    let start = here.checked_sub(half)?;
    (from..=to)
        .map(|step| {
            (
                similarity(samples, start, start + step, half * 2, 0.0),
                here + step,
            )
        })
        .filter(|(alike, at)| *alike > 0.0 && *at + half < samples.len())
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, at)| at)
}

/// Which mark's period goes where.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn placed(marks: &[Mark], pitch: &Track, level: f32, flatness: f32) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(marks.len());
    let mut n = 0;
    while let Some(mark) = marks.get(n) {
        if !mark.voiced {
            out.push((n, mark.at));
            n += 1;
            continue;
        }
        let run = marks.iter().skip(n).take_while(|m| m.voiced).count();
        let last = marks.get(n + run - 1).map_or(mark.at, |m| m.at);
        let mut at = mark.at as f32;
        let mut near = n;
        while at as usize <= last {
            let distance = |n: usize| marks.get(n).map_or(f32::MAX, |m| (m.at as f32 - at).abs());
            while near + 1 < n + run && distance(near + 1) <= distance(near) {
                near += 1;
            }
            out.push((near, at as usize));
            let period = pitch.at(at as usize).unwrap_or(level);
            at = level.mul_add((period / level).powf(1.0 - flatness), at);
        }
        n += run;
    }
    out
}

/// Adds the sound around mark `from`, faded towards its neighbours, at `to`.
#[allow(clippy::cast_precision_loss)]
fn add_period(
    samples: &[f32],
    marks: &[Mark],
    from: usize,
    to: usize,
    out: &mut [f32],
    weight: &mut [f32],
) {
    let Some(middle) = marks.get(from).map(|m| m.at) else {
        return;
    };
    let left = from
        .checked_sub(1)
        .and_then(|n| marks.get(n))
        .map_or(0, |m| middle - m.at);
    let right = marks.get(from + 1).map_or(0, |m| m.at - middle);
    for source in middle - left..middle + right {
        let (distance, width) = if source < middle {
            (middle - source, left)
        } else {
            (source - middle, right)
        };
        let turn = std::f32::consts::PI * distance as f32 / width as f32;
        let fade = turn.cos().mul_add(0.5, 0.5);
        let Some(target) = (to + source).checked_sub(middle) else {
            continue;
        };
        if let (Some(out), Some(weight), Some(sample)) = (
            out.get_mut(target),
            weight.get_mut(target),
            samples.get(source),
        ) {
            *out += sample * fade;
            *weight += fade;
        }
    }
}

/// Two short feedback echoes: a small metal casing.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn resonate(samples: &mut [f32], rate: usize, amount: f32) {
    let dry = samples.to_vec();
    for (seconds, gain) in [(0.0043_f32, 0.55_f32), (0.0067, 0.45)] {
        let delay = ((seconds * rate as f32) as usize).max(1);
        let mut echo = vec![0.0_f32; delay];
        for (n, (sample, dry)) in samples.iter_mut().zip(&dry).enumerate() {
            if let Some(slot) = echo.get_mut(n % delay) {
                let back = *slot;
                *slot = back.mul_add(gain, *dry);
                *sample = (back * gain * amount).mul_add(0.7, *sample);
            }
        }
    }
}

/// Two copies 11 and 17 ms later whose distance drifts slowly.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn chorus(samples: &mut [f32], rate: usize, amount: f32) {
    let dry = samples.to_vec();
    let rate = rate as f32;
    for (seconds, drift, turns) in [(0.011_f32, 0.0009_f32, 0.43_f32), (0.017, 0.0012, 0.31)] {
        for (n, sample) in samples.iter_mut().enumerate() {
            let phase = std::f32::consts::TAU * turns * n as f32 / rate;
            let at = drift.mul_add(phase.sin(), seconds).mul_add(-rate, n as f32);
            if at < 0.0 {
                continue;
            }
            let (whole, part) = (at as usize, at.fract());
            let get = |n: usize| dry.get(n).copied().unwrap_or(0.0);
            let copy = get(whole).mul_add(1.0 - part, get(whole + 1) * part);
            *sample = (copy * amount).mul_add(0.5, *sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 24_000;

    /// A buzz whose pitch swings by `depth` octaves around `level` Hz, with silence and hiss.
    #[allow(clippy::cast_precision_loss)]
    fn voice(level: f32, depth: f32) -> Vec<f32> {
        let mut phase = 0.0_f32;
        let mut noise = 1_u32;
        (0..RATE * 2)
            .map(|n| {
                let time = n as f32 / RATE as f32;
                let pitch = level * (depth * (std::f32::consts::TAU * 1.5 * time).sin()).exp2();
                phase = (phase + pitch / RATE as f32).fract();
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
                match time {
                    t if t < 0.2 => 0.0,
                    t if (0.9..1.0).contains(&t) => hiss * 0.1,
                    _ => (1..8).fold(0.0, |sum, k| {
                        let k = k as f32;
                        0.15_f32.mul_add((std::f32::consts::TAU * k * phase).cos() / k, sum)
                    }),
                }
            })
            .collect()
    }

    /// How far the pitch moves, in octaves, without the outermost twentieths.
    fn swing(samples: &[f32]) -> f32 {
        let mut all: Vec<f32> = track(samples, RATE).periods.into_iter().flatten().collect();
        all.sort_by(f32::total_cmp);
        let at = |part: usize| all.get(all.len() * part / 20).copied().unwrap_or(1.0);
        (at(19) / at(1)).log2()
    }

    fn only(flatness: f32, metal: f32, chorus: f32) -> Amount {
        Amount {
            flatness,
            metal,
            chorus,
        }
    }

    #[test]
    fn off_leaves_every_sample_as_it_is() {
        // Loud, so that the limiter would show.
        let before: Vec<f32> = voice(180.0, 0.4).iter().map(|s| s * 3.0).collect();
        assert!(before.iter().any(|s| s.abs() > 0.9));
        let mut after = before.clone();
        Effect::default().apply(&mut after, RATE, Amount::default());
        Effect::default().apply(&mut after, RATE, only(f32::NAN, -1.0, 0.0));
        assert!(
            before
                .iter()
                .zip(&after)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }

    #[test]
    fn the_melody_goes_and_length_and_loudness_stay() {
        let before = voice(180.0, 0.4);
        assert!(swing(&before) > 0.6, "{}", swing(&before));
        let mut half = before.clone();
        Effect::default().apply(&mut half, RATE, only(0.5, 0.0, 0.0));
        assert!((0.25..0.5).contains(&swing(&half)), "{}", swing(&half));
        for amount in [only(1.0, 0.0, 0.0), only(1.0, 0.6, 0.5)] {
            let mut flat = before.clone();
            Effect::default().apply(&mut flat, RATE, amount);
            assert!(swing(&flat) < 0.04, "{}", swing(&flat));
            assert_eq!(flat.len(), before.len());
            let louder = (power(&flat) / power(&before)).log10() * 10.0;
            assert!(louder.abs() < 0.5, "{louder}");
            assert!(flat.iter().all(|s| s.abs() <= 0.97));
        }
    }

    #[test]
    fn the_note_stays_the_same_from_piece_to_piece() {
        let mut effect = Effect::default();
        let (mut first, mut second) = (voice(180.0, 0.2), voice(220.0, 0.2));
        effect.apply(&mut first, RATE, only(1.0, 0.0, 0.0));
        effect.apply(&mut second, RATE, only(1.0, 0.0, 0.0));
        let note = |s: &[f32]| track(s, RATE).median().unwrap_or(0.0);
        assert!((note(&first) / note(&second)).log2().abs() < 0.01);
        assert!(
            (note(&first) - 24_000.0 / 180.0).abs() < 8.0,
            "{}",
            note(&first)
        );
    }

    #[test]
    fn a_loud_voice_is_rounded_off_and_not_clipped() {
        let mut loud: Vec<f32> = voice(180.0, 0.4).iter().map(|s| s * 3.0).collect();
        assert!(loud.iter().any(|s| s.abs() > 1.0));
        Effect::default().apply(&mut loud, RATE, only(0.0, 0.1, 0.0));
        let peak = loud.iter().fold(0.0_f32, |a, s| a.max(s.abs()));
        assert!((0.8..=0.971).contains(&peak), "{peak}");
    }

    #[test]
    fn odd_input_is_no_problem() {
        let all = only(1.0, 1.0, 1.0);
        for len in [0, 1, 2, 100, 239, 240, 241, 700] {
            for fill in [0.0, 1.0, -1.0] {
                let mut samples = vec![fill; len];
                Effect::default().apply(&mut samples, RATE, all);
                assert_eq!(samples.len(), len);
                assert!(samples.iter().all(|s| s.is_finite()));
            }
        }
        for rate in [0, 1, 7999, 8000, 48_000] {
            let mut samples = voice(180.0, 0.4);
            Effect::default().apply(&mut samples, rate, all);
            assert!(samples.iter().all(|s| s.is_finite()));
        }
    }
}
