//! Splits one round of a loop into its parts, for a [`Record`].

use std::time::{Duration, Instant};

use crate::record::Record;

/// A stopwatch that is read after each part.
#[derive(Debug, Default)]
pub struct Laps {
    last: Option<Instant>,
    parts: Vec<(&'static str, Duration)>,
}

impl Laps {
    /// A round begins. Forgets what was not taken out of the last one.
    pub fn start(&mut self) {
        self.parts.clear();
        self.last = Some(Instant::now());
    }

    /// The part `name` is over; the next one begins. Nothing happens outside of a round.
    pub fn lap(&mut self, name: &'static str) {
        let now = Instant::now();
        if let Some(last) = self.last.replace(now) {
            self.parts.push((name, now.saturating_duration_since(last)));
        } else {
            self.last = None;
        }
    }

    /// The round is over: notes its parts in `record`. All of them together may take `limit`; if
    /// they took longer and none did so alone, the slowest one counts as late.
    pub fn finish(&mut self, record: &mut Record, limit: Duration) {
        self.last = None;
        let together: Duration = self.parts.iter().map(|(_, took)| *took).sum();
        let slowest = self.parts.iter().max_by_key(|(_, took)| *took).copied();
        for (name, took) in self.parts.drain(..) {
            record.note(name, took, limit);
        }
        if let Some((name, took)) = slowest
            && together > limit
            && took <= limit
        {
            record.blame(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slowest_part_is_late_if_only_all_together_took_too_long() {
        let late = |parts: &[(&'static str, u64)]| {
            let mut record = Record::default();
            let mut laps = Laps {
                last: None,
                parts: parts
                    .iter()
                    .map(|&(name, ms)| (name, Duration::from_millis(ms)))
                    .collect(),
            };
            laps.finish(&mut record, Duration::from_millis(16));
            let pieces = &record.report().pieces;
            ["a", "b"].map(|name| pieces.get(name).map_or(0, |piece| piece.late))
        };
        assert_eq!(late(&[("a", 7), ("b", 9)]), [0, 0]);
        assert_eq!(late(&[("a", 8), ("b", 9)]), [0, 1]);
        assert_eq!(late(&[("a", 20), ("b", 9)]), [1, 0]);
    }

    #[test]
    fn each_part_is_noted_once_and_only_within_a_round() {
        let (mut laps, mut record) = (Laps::default(), Record::default());
        laps.lap("before any round");
        laps.start();
        laps.lap("first");
        std::thread::sleep(Duration::from_millis(3));
        laps.lap("second");
        laps.finish(&mut record, Duration::from_millis(2));
        laps.lap("between rounds");
        laps.finish(&mut record, Duration::ZERO);
        let pieces = &record.report().pieces;
        let names: Vec<&str> = pieces.keys().map(String::as_str).collect();
        assert_eq!(names, ["first", "second"]);
        assert_eq!(pieces.get("second").map(|p| (p.runs, p.late)), Some((1, 1)));
    }
}
