//! Splits one round of a loop into its parts, for a [`Record`].

use std::time::{Duration, Instant};

use crate::record::Record;

/// What takes time within a part, noted where it happens. One may be within another: each counts
/// only its own time.
#[derive(Debug, Default)]
pub struct Within(Vec<(&'static str, Duration)>);

/// Where something within a part began.
#[derive(Debug, Clone, Copy)]
pub struct Began {
    at: Instant,
    noted: Duration,
}

impl Within {
    fn sum(&self) -> Duration {
        self.0.iter().map(|(_, took)| *took).sum()
    }

    /// Something begins; [`Self::end`] wants the answer.
    #[must_use]
    pub fn begin(&self) -> Began {
        Began {
            at: Instant::now(),
            noted: self.sum(),
        }
    }

    /// It is over and was `name`.
    pub fn end(&mut self, name: &'static str, began: Began) {
        let inner = self.sum().saturating_sub(began.noted);
        let own = began.at.elapsed().saturating_sub(inner);
        if let Some((_, took)) = self.0.iter_mut().find(|(known, _)| *known == name) {
            *took = took.saturating_add(own);
        } else {
            self.0.push((name, own));
        }
    }
}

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

    /// The part `name` is over, and what took time `within` it is a part of its own: `name` gets
    /// the rest.
    pub fn lap_with(&mut self, name: &'static str, within: &mut Within) {
        let before = self.parts.len();
        self.lap(name);
        let inner = within.sum();
        let noted = within.0.drain(..);
        if self.parts.len() > before {
            if let Some((_, took)) = self.parts.last_mut() {
                *took = took.saturating_sub(inner);
            }
            self.parts.extend(noted);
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
    fn what_is_within_a_part_counts_once_and_by_itself() {
        let ms = Duration::from_millis;
        let (mut laps, mut within) = (Laps::default(), Within::default());
        // Outside of a round it is forgotten.
        let began = within.begin();
        within.end("early", began);
        laps.lap_with("before any round", &mut within);
        let all = Instant::now();
        laps.start();
        let outer = within.begin();
        for _ in 0..2 {
            let inner = within.begin();
            std::thread::sleep(ms(10));
            within.end("inner", inner);
        }
        std::thread::sleep(ms(5));
        within.end("outer", outer);
        laps.lap_with("rest", &mut within);
        let took = |name| {
            let found = laps.parts.iter().find(|(own, _)| *own == name);
            found.map(|(_, took)| *took)
        };
        assert_eq!(laps.parts.len(), 3);
        assert!(took("inner") >= Some(ms(20)));
        assert!(took("outer") >= Some(ms(5)));
        let sum: Duration = laps.parts.iter().map(|(_, took)| *took).sum();
        assert!(sum <= all.elapsed(), "nothing counts twice");
        assert_eq!(within.sum(), Duration::ZERO, "taken out");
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
