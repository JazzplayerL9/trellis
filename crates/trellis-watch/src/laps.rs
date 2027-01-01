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

    /// The round is over: notes its parts in `record`, each of which may take `limit`.
    pub fn finish(&mut self, record: &mut Record, limit: Duration) {
        self.last = None;
        for (name, took) in self.parts.drain(..) {
            record.note(name, took, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
