//! Going through a list while a modifier is held: the order behind `Super+Tab`.
//!
//! A tap goes to the entry used before the current one, so two taps go there and back. With the
//! modifier still held, further taps go on through the list, most recently used first, and
//! around again. The list is fixed when the first tap comes: the entries passed on the way do
//! not count as used. Only where the user stops does, once the modifier goes up
//! ([`settled_history`]).
//!
//! This is the order alone, for any ids. It does not know keys, windows or focus; the
//! compositor's side is `workspace::window_keys` and `wayland_headless::window_keys`.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **`KWin`** (`src/tabbox/tabbox.cpp`, `tabboxconfig.h`; GPL, behavior only): the list is
//!   the focus chain, most recently used first (`FocusChainSwitching`), of the current desktop
//!   on all screens; it is accepted as soon as the modifiers that opened it are no longer held,
//!   whatever other key still is (`modifiersReleased`); `Escape` gives up (`close(true)`).
//! - **Hyprland** (`src/actions/Actions.cpp` `focusCurrentOrLast`; BSD-3-Clause): one step
//!   back in the history per press, so it cannot go further than two windows. Awesome's
//!   `Mod+Tab` (`focus.history.previous`) is the same. Trellis does that for a single tap.

/// A list being gone through, and where in it the user is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldCycle {
    /// The entries, most recently used first; the one it started on, if any, is the first.
    order: Vec<u64>,
    /// The entry reached, as an index into `order`; `None` before the first step when it did
    /// not start on an entry.
    at: Option<usize>,
    /// The entry it started on.
    start: Option<u64>,
}

impl HoldCycle {
    /// Starts on `current` (if anything is current) with the other entries in `recent_first`
    /// order. Entries named twice count once, at their first place.
    #[must_use]
    pub fn new(current: Option<u64>, recent_first: impl IntoIterator<Item = u64>) -> Self {
        let mut order: Vec<u64> = current.into_iter().collect();
        for id in recent_first {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        Self {
            order,
            at: current.map(|_| 0),
            start: current,
        }
    }

    /// Goes one entry on (`forward`: to the one used before) or back, around the ends, passing
    /// every entry that is not `selectable` any more. Returns the entry reached, which is the
    /// current one again if it is the only one left, or `None`, changing nothing, if none is.
    pub fn step(&mut self, forward: bool, mut selectable: impl FnMut(u64) -> bool) -> Option<u64> {
        let len = self.order.len();
        let mut at = self.at;
        for _ in 0..len {
            let next = match (at, forward) {
                (None, true) => 0,
                (None, false) => len.saturating_sub(1),
                (Some(at), true) => at.saturating_add(1).checked_rem(len)?,
                (Some(at), false) => at.checked_sub(1).unwrap_or_else(|| len.saturating_sub(1)),
            };
            at = Some(next);
            if let Some(&id) = self.order.get(next)
                && selectable(id)
            {
                self.at = at;
                return Some(id);
            }
        }
        None
    }

    /// The entry it started on, to go back to when the user gives up.
    #[must_use]
    pub const fn start(&self) -> Option<u64> {
        self.start
    }

    /// The entry reached.
    #[must_use]
    pub fn current(&self) -> Option<u64> {
        self.at.and_then(|at| self.order.get(at).copied())
    }

    /// The whole list, most recently used first as it was at the start. For a window list on
    /// screen, which Trellis does not draw yet.
    #[must_use]
    pub fn order(&self) -> &[u64] {
        &self.order
    }
}

/// The history of use (least recent first) once a cycle is over.
///
/// It is as it was `before` the cycle, without the entries that are gone (not in `now`), with
/// those that came meanwhile after them in the order of `now`, and with `last`, where the user
/// stopped, as the most recent one.
#[must_use]
pub fn settled_history(before: &[u64], now: &[u64], last: Option<u64>) -> Vec<u64> {
    let mut history: Vec<u64> = before
        .iter()
        .copied()
        .filter(|id| now.contains(id))
        .collect();
    for &id in now {
        if !history.contains(&id) {
            history.push(id);
        }
    }
    if let Some(last) = last
        && history.contains(&last)
    {
        history.retain(|&id| id != last);
        history.push(last);
    }
    history
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_goes_to_the_one_before_and_more_taps_go_on_and_around() {
        let mut cycle = HoldCycle::new(Some(5), [4, 3, 2]);
        assert_eq!(cycle.order(), [5, 4, 3, 2]);
        assert_eq!((cycle.start(), cycle.current()), (Some(5), Some(5)));
        let all = |_| true;
        assert_eq!(cycle.step(true, all), Some(4));
        assert_eq!(cycle.current(), Some(4));
        assert_eq!(cycle.step(true, all), Some(3));
        assert_eq!(cycle.step(true, all), Some(2));
        assert_eq!(cycle.step(true, all), Some(5));
        assert_eq!(cycle.step(true, all), Some(4));
        // The start does not move with it.
        assert_eq!(cycle.start(), Some(5));
    }

    #[test]
    fn backwards_starts_with_the_least_recent_one() {
        let mut cycle = HoldCycle::new(Some(5), [4, 3, 2]);
        let all = |_| true;
        assert_eq!(cycle.step(false, all), Some(2));
        assert_eq!(cycle.step(false, all), Some(3));
        assert_eq!(cycle.step(true, all), Some(2));
        assert_eq!(cycle.step(true, all), Some(5));
        assert_eq!(cycle.step(false, all), Some(2));
    }

    #[test]
    fn without_a_current_entry_the_first_tap_takes_the_most_recent_one() {
        let mut cycle = HoldCycle::new(None, [4, 3]);
        assert_eq!((cycle.start(), cycle.current()), (None, None));
        assert_eq!(cycle.step(true, |_| true), Some(4));
        assert_eq!(cycle.step(true, |_| true), Some(3));
        let mut back = HoldCycle::new(None, [4, 3]);
        assert_eq!(back.step(false, |_| true), Some(3));
        assert_eq!(back.step(false, |_| true), Some(4));
    }

    #[test]
    fn entries_that_are_gone_are_passed_in_both_directions() {
        let mut cycle = HoldCycle::new(Some(5), [4, 3, 2]);
        assert_eq!(cycle.step(true, |id| id != 4), Some(3));
        assert_eq!(cycle.step(true, |id| id != 2 && id != 5), Some(4));
        assert_eq!(cycle.step(false, |id| id != 5 && id != 2), Some(3));
        // Only the current one is left: it stays.
        assert_eq!(cycle.step(true, |id| id == 3), Some(3));
        assert_eq!(cycle.step(false, |id| id == 3), Some(3));
        // None left: nothing, and the place is kept.
        assert_eq!(cycle.step(true, |_| false), None);
        assert_eq!(cycle.current(), Some(3));
        assert_eq!(cycle.step(true, |_| true), Some(2));
    }

    #[test]
    fn empty_single_and_repeated_lists_are_harmless() {
        let mut empty = HoldCycle::new(None, []);
        assert_eq!(empty.step(true, |_| true), None);
        assert_eq!(empty.step(false, |_| true), None);
        assert_eq!(empty.current(), None);
        let mut single = HoldCycle::new(Some(1), []);
        assert_eq!(single.step(true, |_| true), Some(1));
        assert_eq!(single.step(false, |_| true), Some(1));
        let mut repeated = HoldCycle::new(Some(1), [2, 1, 2, u64::MAX, 2]);
        assert_eq!(repeated.order(), [1, 2, u64::MAX]);
        assert_eq!(repeated.step(false, |_| true), Some(u64::MAX));
    }

    #[test]
    fn only_the_entry_stopped_on_counts_as_used() {
        // 1 least recent, 5 the one it started on. Passed 4 and 3, stopped on 3.
        assert_eq!(
            settled_history(&[1, 2, 3, 4, 5], &[1, 2, 4, 5, 3], Some(3)),
            [1, 2, 4, 5, 3]
        );
        // What happened on the way does not show: the same result from any order now.
        assert_eq!(
            settled_history(&[1, 2, 3, 4, 5], &[5, 4, 3, 2, 1], Some(3)),
            [1, 2, 4, 5, 3]
        );
        // Given up: back on 5, as before.
        assert_eq!(
            settled_history(&[1, 2, 3, 4, 5], &[1, 2, 5, 4, 3], Some(5)),
            [1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn entries_that_went_are_dropped_and_new_ones_come_after_the_old() {
        assert_eq!(
            settled_history(&[1, 2, 3], &[3, 9, 1, 8], Some(1)),
            [3, 9, 8, 1]
        );
        // Stopped on nothing, or on one that is gone: nothing is moved.
        assert_eq!(settled_history(&[1, 2, 3], &[3, 2, 1], None), [1, 2, 3]);
        assert_eq!(settled_history(&[1, 2, 3], &[3, 1], Some(2)), [1, 3]);
        assert_eq!(settled_history(&[], &[], Some(1)), Vec::<u64>::new());
        // A new one that is where the user stopped is the most recent.
        assert_eq!(settled_history(&[1, 2], &[2, 7, 1], Some(7)), [1, 2, 7]);
    }
}
