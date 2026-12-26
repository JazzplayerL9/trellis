//! How high a voice is, moment by moment.
//!
//! Each frame is compared with itself a little later (normalised autocorrelation). Good matches
//! are candidates for the period; the best path through them avoids octave jumps.
//!
//! # Research
//! The method and its costs follow P. Boersma, "Accurate short-term analysis of the fundamental
//! frequency" (1993), as described in the paper; the code is our own.

/// Time between two frames, in parts of a second.
const FRAMES_PER_SECOND: usize = 100;
/// The range searched, in Hz: from a deep man to an excited child.
const LOWEST: usize = 65;
const HIGHEST: usize = 500;
/// A match below this is noise, not voice.
const VOICED_FROM: f32 = 0.45;
/// Cost of starting or ending voice, and of a jump by an octave.
const SWITCH: f32 = 0.14;
const JUMP: f32 = 0.6;
/// Slight preference for the shorter of two equally good periods.
const OCTAVE: f32 = 0.03;
const MOST_CANDIDATES: usize = 6;

/// The periods of a voice, in samples; one entry per frame, `None` where nothing is voiced.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// Samples between two frames.
    pub hop: usize,
    /// The period at frame `n`, whose middle is sample `n * hop`.
    pub periods: Vec<Option<f32>>,
}

impl Track {
    /// The period at sample `at`.
    #[must_use]
    pub fn at(&self, at: usize) -> Option<f32> {
        let frame = (at + self.hop / 2) / self.hop.max(1);
        self.periods.get(frame).copied().flatten()
    }

    /// The middle one of all periods.
    #[must_use]
    pub fn median(&self) -> Option<f32> {
        let mut all: Vec<f32> = self.periods.iter().copied().flatten().collect();
        all.sort_by(f32::total_cmp);
        all.get(all.len() / 2).copied()
    }
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    period: Option<f32>,
    merit: f32,
}

/// Follows the pitch of `samples`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn track(samples: &[f32], rate: usize) -> Track {
    let hop = (rate / FRAMES_PER_SECOND).max(1);
    let loudest = samples.iter().fold(0.0_f32, |a, s| a.max(s.abs()));
    let frames: Vec<Vec<Candidate>> = (0..samples.len().div_ceil(hop))
        .map(|frame| candidates(samples, frame * hop, rate, loudest))
        .collect();
    Track {
        hop,
        periods: best_path(&frames),
    }
}

#[allow(clippy::cast_precision_loss)]
fn candidates(samples: &[f32], middle: usize, rate: usize, loudest: f32) -> Vec<Candidate> {
    let mut found = vec![Candidate {
        period: None,
        merit: VOICED_FROM,
    }];
    let window = rate / 40;
    let (shortest, longest) = (rate / HIGHEST, rate / LOWEST);
    let matches: Vec<f32> = (shortest.saturating_sub(1)..=longest + 1)
        .map(|lag| {
            let start = middle.saturating_sub(usize::midpoint(window, lag));
            similarity(samples, start, start + lag, window, loudest)
        })
        .collect();
    let mut peaks: Vec<Candidate> = matches
        .windows(3)
        .enumerate()
        .filter_map(|(n, three)| {
            let [before, here, after] = three else {
                return None;
            };
            if *here < 0.3 || here < before || here <= after {
                return None;
            }
            let bend = before - 2.0 * here + after;
            let shift = if bend.abs() > 1e-9 {
                0.5 * (before - after) / bend
            } else {
                0.0
            };
            let period = (shortest + n) as f32 + shift;
            let merit = here - OCTAVE * (period / shortest as f32).log2();
            Some(Candidate {
                period: Some(period),
                merit,
            })
        })
        .collect();
    peaks.sort_by(|a, b| b.merit.total_cmp(&a.merit));
    found.extend(peaks.into_iter().take(MOST_CANDIDATES));
    found
}

/// How alike two stretches are: 1 for the same shape, 0 for none or for near silence.
#[must_use]
pub fn similarity(samples: &[f32], a: usize, b: usize, len: usize, loudest: f32) -> f32 {
    let (Some(a), Some(b)) = (samples.get(a..a + len), samples.get(b..b + len)) else {
        return 0.0;
    };
    let (mut both, mut left, mut right) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (x, y) in a.iter().zip(b) {
        both += x * y;
        left += x * x;
        right += y * y;
    }
    #[allow(clippy::cast_precision_loss)]
    let silence = len as f32 * (loudest * 0.01).powi(2);
    if left.min(right) <= silence {
        return 0.0;
    }
    both / (left * right).sqrt()
}

fn best_path(frames: &[Vec<Candidate>]) -> Vec<Option<f32>> {
    let cost = |a: Option<f32>, b: Option<f32>| match (a, b) {
        (Some(a), Some(b)) => JUMP * (a / b).log2().abs(),
        (None, None) => 0.0,
        _ => SWITCH,
    };
    // For each frame and candidate: the merit up to here, and the candidate before it.
    let mut steps: Vec<Vec<(f32, usize)>> = Vec::with_capacity(frames.len());
    let mut earlier: &[Candidate] = &[];
    for frame in frames {
        let sums = steps.last();
        let step = frame
            .iter()
            .map(|here| {
                let best = earlier
                    .iter()
                    .zip(sums.into_iter().flatten())
                    .enumerate()
                    .map(|(n, (from, (sum, _)))| (sum - cost(from.period, here.period), n))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap_or((0.0, 0));
                (best.0 + here.merit, best.1)
            })
            .collect();
        steps.push(step);
        earlier = frame;
    }
    let mut pick = steps.last().and_then(|last| {
        let best = last.iter().enumerate();
        best.max_by(|a, b| a.1.0.total_cmp(&b.1.0)).map(|(n, _)| n)
    });
    let mut path: Vec<Option<f32>> = frames
        .iter()
        .zip(&steps)
        .rev()
        .map(|(frame, step)| {
            let n = pick.unwrap_or(0);
            pick = step.get(n).map(|(_, from)| *from);
            frame.get(n).and_then(|c| c.period)
        })
        .collect();
    path.reverse();
    path
}
