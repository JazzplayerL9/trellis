//! A message with a secret in it does not leave the computer by accident.
//!
//! Before a message goes to an AI on another computer, it is looked at for passwords, keys and the
//! like ([`looks_like_secret`]). If it may have one, it stays in the message box and the footer says
//! why; Enter sends it all the same. That is a guess, and for the user to decide: no card, since
//! nothing but their own words is concerned.
//!
//! # Research
//! `gitleaks` and GitHub's push protection (behaviour only) stop text with the shape of a key before
//! it leaves, name the kind, and let the author go on.

use std::time::{Duration, Instant};

use trellis_proto::secrets::looks_like_secret;

/// An Enter that comes sooner than this was held down, or was pressed before the words were read.
const TO_READ: Duration = Duration::from_millis(600);

/// The message the user was asked about.
#[derive(Debug, Default)]
pub(super) struct Outgoing {
    asked: Option<(String, Instant)>,
}

impl Outgoing {
    /// What to tell the user instead of sending `text`, or `None` if it can go.
    pub(super) fn hold(&mut self, text: &str, now: Instant) -> Option<String> {
        let kind = looks_like_secret(text)?;
        if let Some((asked, at)) = &self.asked
            && asked == text
        {
            if now.duration_since(*at) >= TO_READ {
                self.asked = None;
                return None;
            }
        } else {
            self.asked = Some((text.to_owned(), now));
        }
        Some(format!(
            "Not sent: this looks like {kind}. Enter sends it to the AI anyway."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_needs_a_second_enter() {
        let mut outgoing = Outgoing::default();
        let now = Instant::now();
        let later = now + TO_READ;
        assert_eq!(outgoing.hold("how do I change my password?", now), None);
        let text = "the wifi password is tulip42";
        let said = outgoing.hold(text, now).unwrap_or_default();
        assert!(said.contains("a password") && !said.contains("tulip42"));
        assert!(outgoing.hold(text, now).is_some(), "the key is still down");
        // Another text is another question.
        assert!(outgoing.hold("my pin is 4821", later).is_some());
        assert!(outgoing.hold(text, later).is_some());
        assert_eq!(outgoing.hold(text, later + TO_READ), None);
        assert!(
            outgoing.hold(text, later + TO_READ * 2).is_some(),
            "each time"
        );
    }
}
