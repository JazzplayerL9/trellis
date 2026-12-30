//! What the keeper has offered as the clipboard, until each offer is over.
//!
//! Setting the clipboard is a request: the compositor may refuse it, because the session was
//! locked in that instant or a program copied after the user chose. It says so by cancelling
//! the new source, and then the one from before is still the clipboard. So a source counts
//! until it is cancelled, whatever was offered after it, and each delivers the entry it was
//! made for.
//!
//! An offer that is accepted comes back as the clipboard ([`Offers::confirm`]); one that is
//! cancelled before that was refused. The compositor (Smithay 0.7) sends both in the order in
//! which it did things: it cancels the source that is replaced, then names the new clipboard.

/// One source of the keeper's.
#[derive(Debug)]
struct Offer<S, C> {
    source: S,
    /// The number of the entry it delivers.
    entry: u64,
    /// The user chose it in the list; otherwise it filled an empty clipboard.
    taken: bool,
    /// The compositor has named it as the clipboard.
    confirmed: bool,
    /// A program's copy came after it: what happens to it says nothing about the list.
    superseded: bool,
    /// The reading of a program's copy that it interrupted.
    interrupted: Option<C>,
}

/// What the end of a source means.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended<C> {
    /// Nothing: another one is the clipboard, or a program's copy is, which is known.
    Nothing,
    /// The keeper has lost the clipboard.
    Lost,
    /// The compositor did not take what the user chose: the clipboard is what it was, and the
    /// copy that was being read is to be read on.
    ChoiceRefused(Option<C>),
    /// The compositor did not let the keeper fill the clipboard.
    FillingRefused,
}

/// All sources of the keeper's that are not over, oldest first. `S` is a source, `C` a reading.
#[derive(Debug)]
pub struct Offers<S, C>(Vec<Offer<S, C>>);

impl<S, C> Default for Offers<S, C> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<S: PartialEq, C> Offers<S, C> {
    /// Whether the keeper offers nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `source` was offered as the clipboard and delivers `entry`.
    pub fn add(&mut self, source: S, entry: u64, taken: bool, interrupted: Option<C>) {
        self.0.push(Offer {
            source,
            entry,
            taken,
            confirmed: false,
            superseded: false,
            interrupted,
        });
    }

    /// The entry that `source` delivers.
    #[must_use]
    pub fn entry_of(&self, source: &S) -> Option<u64> {
        let offer = self.0.iter().find(|offer| offer.source == *source)?;
        Some(offer.entry)
    }

    /// The compositor named an offer of the keeper's as the clipboard: the first that it has
    /// not named yet.
    pub fn confirm(&mut self) {
        if let Some(offer) = self.0.iter_mut().find(|offer| !offer.confirmed) {
            offer.confirmed = true;
        }
    }

    /// A program copied after everything offered so far.
    pub fn supersede(&mut self) {
        for offer in &mut self.0 {
            offer.superseded = true;
        }
    }

    /// The readings that were interrupted, which are of no use any more.
    pub fn take_interrupted(&mut self) -> impl Iterator<Item = C> + '_ {
        self.0
            .iter_mut()
            .filter_map(|offer| offer.interrupted.take())
    }

    /// `source` was cancelled.
    pub fn end(&mut self, source: &S) -> Ended<C> {
        let Some(at) = self.0.iter().position(|offer| offer.source == *source) else {
            return Ended::Nothing;
        };
        let newest = at.saturating_add(1) == self.0.len();
        let offer = self.0.remove(at);
        if !newest || offer.superseded {
            Ended::Nothing
        } else if offer.confirmed {
            Ended::Lost
        } else if offer.taken {
            Ended::ChoiceRefused(offer.interrupted)
        } else {
            Ended::FillingRefused
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keeper filled the empty clipboard with entry 10 as source 1.
    fn owning() -> Offers<u8, &'static str> {
        let mut offers = Offers::default();
        offers.add(1, 10, false, None);
        offers.confirm();
        offers
    }

    #[test]
    fn a_refused_choice_leaves_the_source_from_before_at_work() {
        let mut offers = owning();
        offers.add(2, 20, true, None);
        assert_eq!(offers.end(&2), Ended::ChoiceRefused(None));
        assert_eq!(offers.entry_of(&1), Some(10), "it delivers no more");
        assert!(!offers.is_empty());
        assert_eq!(offers.end(&1), Ended::Lost);
        assert!(offers.is_empty());
    }

    #[test]
    fn an_accepted_choice_replaces_the_source_from_before() {
        let mut offers = owning();
        offers.add(2, 20, true, None);
        assert_eq!(offers.end(&1), Ended::Nothing);
        offers.confirm();
        assert_eq!(offers.entry_of(&2), Some(20));
        assert_eq!(offers.end(&2), Ended::Lost);
        assert_eq!(offers.end(&2), Ended::Nothing, "ended twice");
    }

    #[test]
    fn a_refused_choice_gives_the_interrupted_reading_back() {
        let mut offers = Offers::default();
        offers.add(1, 10, true, Some("a copy"));
        assert_eq!(offers.end(&1), Ended::ChoiceRefused(Some("a copy")));
        offers.add(2, 10, true, Some("a copy"));
        assert_eq!(offers.take_interrupted().count(), 1);
        assert_eq!(offers.end(&2), Ended::ChoiceRefused(None));
    }

    #[test]
    fn after_a_programs_copy_the_end_of_an_older_offer_means_nothing() {
        let mut offers = owning();
        offers.add(2, 20, true, None);
        offers.supersede();
        assert_eq!(offers.end(&1), Ended::Nothing);
        assert_eq!(offers.end(&2), Ended::Nothing);
        offers.add(3, 30, false, None);
        assert_eq!(offers.end(&3), Ended::FillingRefused);
    }

    #[test]
    fn offers_are_confirmed_in_order() {
        let mut offers = Offers::<u8, ()>::default();
        offers.add(1, 10, false, None);
        offers.add(2, 20, true, None);
        // This is about the first; the second is refused afterwards.
        offers.confirm();
        assert_eq!(offers.end(&2), Ended::ChoiceRefused(None));
        assert_eq!(offers.end(&1), Ended::Lost);
    }
}
