//! A message with a secret in it does not leave the computer by accident.
//!
//! Before a message goes to an AI on another computer, it is looked at for passwords, keys and the
//! like ([`secret_in_message`]). If it may have one, it stays in the message box and the footer says
//! why; Enter, right after that and with nothing in between, sends it all the same. That is a guess,
//! and for the user to decide: no card, since nothing but their own words is concerned. What was said
//! with the panel closed only waits there, since nobody has read the reason.
//!
//! # Research
//! `gitleaks` and GitHub's push protection (behaviour only) stop text with the shape of a key before
//! it leaves, name the kind, and let the author go on.

use std::hash::{BuildHasher as _, RandomState};
use std::time::{Duration, Instant};

use trellis_proto::secrets::{Secret, secret_in_message};

use super::app::App;

/// An Enter that comes sooner than this was pressed before the words were read.
const TO_READ: Duration = Duration::from_millis(600);

/// An Enter that comes later than this is about something else.
const TO_ANSWER: Duration = Duration::from_mins(1);

/// Which message the user was asked about, and when.
#[derive(Debug, Default)]
pub(super) struct Outgoing {
    /// Of the message only a number, so that no copy of it stays.
    asked: Option<(u64, Instant)>,
    numbers: RandomState,
}

impl Outgoing {
    /// Whether `text` has to wait: the user has not just been told about it.
    fn waits(&mut self, text: &str, now: Instant) -> bool {
        let number = self.numbers.hash_one(text);
        let told = self.asked.take().is_some_and(|(asked, at)| {
            asked == number && (TO_READ..=TO_ANSWER).contains(&now.duration_since(at))
        });
        if !told {
            self.asked = Some((number, now));
        }
        !told
    }

    /// The user did something else: the next Enter is no answer.
    pub(super) const fn forget(&mut self) {
        self.asked = None;
    }
}

impl App {
    /// What secret `text` may have in it, if it would go to another computer.
    pub(super) fn secret_going_out(&mut self, text: &str) -> Option<Secret> {
        let kind = secret_in_message(text)?;
        // As it is in the file now. A workshop chat is always with an AI elsewhere.
        self.read_settings();
        (self.settings.online || self.model.workshop().is_some()).then_some(kind)
    }

    /// Whether the message in the box stays there for now because of that. Says so.
    pub(super) fn holds_secret(&mut self) -> bool {
        let text = self.model.editor.text().to_owned();
        let Some(kind) = self.secret_going_out(&text) else {
            return false;
        };
        let waits = self.outgoing.waits(&text, Instant::now());
        if waits {
            self.say(&format!(
                "Not sent: this looks like {kind}. Enter sends it to the AI anyway."
            ));
        }
        waits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_next_enter_is_an_answer() {
        let mut outgoing = Outgoing::default();
        let now = Instant::now();
        let after = |times: u32| now + TO_READ * times;
        assert!(outgoing.waits("a", now));
        assert!(outgoing.waits("a", now), "before the words were read");
        assert!(!outgoing.waits("a", after(1)));
        assert!(outgoing.waits("a", after(2)), "each time anew");
        assert!(outgoing.waits("b", after(3)), "another message");
        assert!(outgoing.waits("a", after(4)));
        outgoing.forget();
        assert!(outgoing.waits("a", after(5)));
        assert!(outgoing.waits("a", after(5) + TO_ANSWER * 2), "too late");
        // One that came too soon begins the time again.
        let soon = after(5) + TO_ANSWER * 2 + TO_READ / 2;
        assert!(outgoing.waits("a", soon));
        assert!(outgoing.waits("a", soon + TO_READ / 2));
    }
}
