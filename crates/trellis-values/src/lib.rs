//! Named values: what the pieces of the desktop (bar items, widgets, layouts, the AI) know
//! about the world and about each other, and how old it is.
//!
//! A piece never asks another one and never waits for it. Whoever measures or computes
//! something [sets](Values::set) it under a name; whoever wants it [reads](Values::get) the
//! last value there is. Each value carries the moment it was made, so a reader can tell a
//! number of now from one whose source died an hour ago.
//!
//! # Rules
//! - **Renewed is not changed.** Setting the same value again makes it young but wakes nobody:
//!   [`Values::changed`] tells only of values that differ. Round to what is shown before
//!   setting, or every tick is a change.
//! - **The source says how long a value is good for** ([`Lifetime`]), not the reader: only it
//!   knows how often it measures. After that the value is [`Freshness::Old`]. It is still
//!   there; what to do about it is up to the reader (show it grey, show nothing).
//! - **No clock in here.** Every call is given the time, so tests need not wait.
//! - **Sleep does not age anything.** [`Instant`] stands still on Linux while the machine
//!   sleeps, so every source has its whole time again afterwards, instead of all values being
//!   old at once. What must know of the hours that passed (the weather) has to be measured
//!   anew on waking.
//! - Permissions and secrets are never named values: everybody may read everything here.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::time::{Duration, Instant};

/// Something a value can be.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Known not to exist, such as the charge of a battery where there is none.
    Nothing,
    /// Yes or no.
    Flag(bool),
    /// A whole number.
    Whole(i64),
    /// A measured number.
    Number(f64),
    /// Words.
    Text(String),
    /// A row of measurements, oldest first.
    Series(Vec<f64>),
    /// A table: each row has its values by name.
    Rows(Vec<BTreeMap<String, Self>>),
}

/// How long a value may be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// Until it is set again: it is told when it changes, like the workspace on view.
    UntilChanged,
    /// This long: it is measured again and again, and silence means that the source is gone.
    For(Duration),
}

/// Whether a value may be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Yes.
    Fresh,
    /// Its source has not renewed it in time.
    Old,
}

/// A value with its history.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    value: Value,
    made: Instant,
    lifetime: Lifetime,
    /// The state of the table in which it last became another value.
    changed: Version,
}

/// A state of the table. Later ones are greater.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(u64);

/// The table of all named values.
#[derive(Debug, Clone, Default)]
pub struct Values {
    entries: BTreeMap<String, Entry>,
    version: Version,
}

impl Entry {
    /// The value.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }

    /// How old it is at `now`.
    #[must_use]
    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.made)
    }

    /// Whether it may be believed at `now`.
    #[must_use]
    pub fn freshness(&self, now: Instant) -> Freshness {
        match self.lifetime {
            Lifetime::For(good) if self.age(now) > good => Freshness::Old,
            Lifetime::For(_) | Lifetime::UntilChanged => Freshness::Fresh,
        }
    }
}

impl Values {
    /// `name` is `value`, as found at `now`. Returns whether that is news.
    pub fn set(&mut self, name: &str, value: Value, lifetime: Lifetime, now: Instant) -> bool {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.made = now;
            entry.lifetime = lifetime;
            if entry.value == value {
                return false;
            }
            self.version.0 = self.version.0.saturating_add(1);
            entry.value = value;
            entry.changed = self.version;
            return true;
        }
        self.version.0 = self.version.0.saturating_add(1);
        let entry = Entry {
            value,
            made: now,
            lifetime,
            changed: self.version,
        };
        self.entries.insert(name.to_owned(), entry);
        true
    }

    /// The last value of `name`, if it ever had one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.get(name)
    }

    /// The state of the table now, to ask [`Self::changed`] with later.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// Whether `wanted`, or anything below it, became another value after `since`. `system`
    /// has `system.load` below it, but not `systems`.
    #[must_use]
    pub fn changed(&self, wanted: &str, since: Version) -> bool {
        self.below(wanted).any(|(_, entry)| entry.changed > since)
    }

    /// When the first of the values that are still fresh at `now`, in `wanted` or below it,
    /// becomes old, unless its source renews it. A reader has to look again then.
    #[must_use]
    pub fn next_old(&self, wanted: &str, now: Instant) -> Option<Instant> {
        self.below(wanted)
            .filter(|(_, entry)| entry.freshness(now) == Freshness::Fresh)
            .filter_map(|(_, entry)| match entry.lifetime {
                // It is old only *after* its time.
                Lifetime::For(good) => entry.made.checked_add(good + Duration::from_millis(1)),
                Lifetime::UntilChanged => None,
            })
            .min()
    }

    /// `wanted` and everything below it, in order of their names.
    pub fn below<'a>(&'a self, wanted: &'a str) -> impl Iterator<Item = (&'a str, &'a Entry)> {
        self.entries
            .range::<str, _>((Bound::Included(wanted), Bound::Unbounded))
            .map(|(name, entry)| (name.as_str(), entry))
            .take_while(move |(name, _)| name.starts_with(wanted))
            .filter(move |(name, _)| {
                name.strip_prefix(wanted)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const GOOD: Lifetime = Lifetime::For(Duration::from_secs(3));

    #[test]
    fn renewing_makes_a_value_young_but_is_no_news() {
        let start = Instant::now();
        let mut values = Values::default();
        assert!(values.set("system.load", Value::Number(0.5), GOOD, start));
        let seen = values.version();
        assert!(!values.set("system.load", Value::Number(0.5), GOOD, start + SECOND));
        assert!(!values.changed("system.load", seen));
        let age = |values: &Values| values.get("system.load").map(|e| e.age(start + 2 * SECOND));
        assert_eq!(age(&values), Some(SECOND));

        assert!(values.set("system.load", Value::Number(0.6), GOOD, start + SECOND));
        assert!(values.changed("system.load", seen));
        assert!(!values.changed("system.load", values.version()));
    }

    #[test]
    fn a_value_gets_old_when_its_source_falls_silent() {
        let start = Instant::now();
        let mut values = Values::default();
        values.set("system.load", Value::Number(0.5), GOOD, start);
        let place = Value::Text("2".to_owned());
        values.set("wm.workspace", place.clone(), Lifetime::UntilChanged, start);
        let fresh = |values: &Values, name: &str, at| values.get(name).map(|e| e.freshness(at));
        assert_eq!(
            fresh(&values, "system.load", start + 3 * SECOND),
            Some(Freshness::Fresh)
        );
        let old_at = values.next_old("system", start).unwrap_or(start);
        assert_eq!(fresh(&values, "system.load", old_at), Some(Freshness::Old));
        // Old, but still there, and nothing more to wait for.
        assert!(values.get("system.load").is_some());
        assert_eq!(values.next_old("system", old_at), None);
        let year = start + 31_536_000 * SECOND;
        assert_eq!(fresh(&values, "wm.workspace", year), Some(Freshness::Fresh));
        assert_eq!(values.next_old("wm", start), None);
        assert_eq!(values.get("wm.workspace").map(Entry::value), Some(&place));
    }

    #[test]
    fn a_reader_of_a_group_hears_of_everything_in_it_and_of_nothing_else() {
        let now = Instant::now();
        let mut values = Values::default();
        for name in ["system", "system.load", "systems", "system-two", "wm.title"] {
            values.set(name, Value::Flag(true), Lifetime::UntilChanged, now);
        }
        let names: Vec<&str> = values.below("system").map(|(name, _)| name).collect();
        assert_eq!(names, ["system", "system.load"]);
        let seen = values.version();
        values.set("systems", Value::Whole(1), Lifetime::UntilChanged, now);
        assert!(!values.changed("system", seen));
        values.set("system.load", Value::Series(vec![1.0]), GOOD, now);
        assert!(values.changed("system", seen));
        assert!(!values.changed("system.load.more", seen));
    }
}
