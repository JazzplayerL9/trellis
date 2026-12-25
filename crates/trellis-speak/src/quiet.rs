//! The silence at the edges of a piece of speech.

/// Samples below this (-40 dB) count as silence: the hiss and breath the model puts around
/// speech, not speech itself.
const SILENT: f32 = 0.01;

/// How many samples of silence `samples` begins and ends with. All of them, both times, if
/// nothing in it can be heard.
#[must_use]
pub fn edges(samples: &[f32]) -> (usize, usize) {
    let heard = |s: &f32| s.abs() > SILENT;
    let all = samples.len();
    let lead = samples.iter().position(heard).unwrap_or(all);
    let tail = samples.iter().rev().position(heard).unwrap_or(all);
    (lead, tail)
}

/// Cuts the silence at the start and the end of `samples`, where asked, down to `keep` samples,
/// which are faded so that no click is heard.
pub fn trim(samples: &mut Vec<f32>, keep: usize, start: bool, end: bool) {
    let (lead, tail) = edges(samples);
    if lead == samples.len() {
        return;
    }
    if end {
        samples.truncate(samples.len() - tail.saturating_sub(keep));
        fade(samples.iter_mut().rev(), keep.min(tail));
    }
    if start {
        samples.drain(..lead.saturating_sub(keep));
        fade(samples.iter_mut(), keep.min(lead));
    }
}

/// Raises the first `over` samples from nothing.
fn fade<'a>(samples: impl Iterator<Item = &'a mut f32>, over: usize) {
    for (i, sample) in samples.take(over).enumerate() {
        // A few hundred at most.
        #[allow(clippy::cast_precision_loss)]
        let part = i as f32 / over as f32;
        *sample *= part;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_are_what_cannot_be_heard() {
        assert_eq!(edges(&[]), (0, 0));
        assert_eq!(edges(&[0.0, 0.009, -0.5, 0.0, 0.4, -0.01]), (2, 1));
        assert_eq!(edges(&[0.0; 5]), (5, 5));
        assert_eq!(edges(&[f32::NAN, 0.3]), (1, 0));
    }

    #[test]
    fn trimming_keeps_the_speech_and_a_faded_margin() {
        let mut edge = vec![0.008; 6];
        edge.extend([0.5, 0.0, 0.0, 0.0, 0.0, -0.5]);
        edge.extend([0.008; 6]);
        let speech = [0.5, 0.0, 0.0, 0.0, 0.0, -0.5];
        let both = [[0.0, 0.004].as_slice(), &speech, &[0.004, 0.0]].concat();
        let mut samples = edge.clone();
        trim(&mut samples, 2, true, true);
        assert_eq!(samples, both);
        let mut samples = edge.clone();
        trim(&mut samples, 2, false, true);
        assert_eq!(samples.get(..12), edge.get(..12));
        assert_eq!(samples.len(), 14);
        let mut samples = edge.clone();
        trim(&mut samples, 2, false, false);
        assert_eq!(samples, edge);
        // Less silence than may be kept: nothing is cut.
        let mut samples = speech.to_vec();
        trim(&mut samples, 2, true, true);
        assert_eq!(samples, speech);
        let mut silent = vec![0.001; 4];
        trim(&mut silent, 1, true, true);
        assert_eq!(silent, [0.001; 4]);
    }
}
