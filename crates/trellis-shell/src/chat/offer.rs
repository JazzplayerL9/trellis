//! What Ctrl+Enter may do to memory, and the notes that say so.
//!
//! When an answer puts a pasted "remember ..." on the review list, or saves an entry as
//! local only, the panel offers one thing for it: Ctrl+Enter **accepts** the waiting text,
//! or **shares** the local-only entry with cloud providers. Sharing cannot be called back,
//! and Ctrl+Enter is a chord people press from habit, so the offer is narrow:
//!
//! * only for an entry whose text the panel shows whole and unaltered;
//! * only while its note is on screen, the panel is open and the message box is empty;
//! * for two minutes ([`OFFER_LASTS`]), and not past the next message, a new
//!   conversation, closing the panel, the lock screen or Privacy Blackout;
//! * sharing takes two separate presses: the first rewrites the note to say that the
//!   text will go to cloud providers, and any other key, a click, losing the keyboard or
//!   ten seconds ([`SHARE_WAITS`]) cancels. Ctrl+Enter never repeats while held;
//! * a press counts only once the note it answers has been painted and has stood for a
//!   moment ([`SEEN_FOR`]), so nothing is accepted or sent that nobody could have read;
//! * the limits are counted on two clocks ([`Clock`]): the steady one stands still while
//!   the laptop sleeps, so a jump of the wall clock past a limit ends the offer too.
//!
//! The instruction is a note of its own that holds nothing but Trellis's words, and the
//! entry's text is in another note, so stored text cannot pass for the instruction. When
//! the offer is over the note is rewritten and no longer names the chord.

use std::time::{Duration, Instant, SystemTime};

use trellis_proto::ai_events::MemoryOp;

use super::clean::clean_line;

/// How long an offer stands.
pub const OFFER_LASTS: Duration = Duration::from_secs(120);

/// How long the second Ctrl+Enter of a share may take.
pub const SHARE_WAITS: Duration = Duration::from_secs(10);

/// How long a note must have been on screen before Ctrl+Enter answers it.
pub const SEEN_FOR: Duration = Duration::from_millis(700);

/// A moment on both clocks. The steady clock does not count time asleep, and the wall
/// clock can be set; an offer's limits hold on whichever says more time has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    /// The steady clock.
    pub steady: Instant,
    /// The wall clock.
    pub wall: SystemTime,
}

impl Clock {
    /// Now.
    #[must_use]
    pub fn now() -> Self {
        Self {
            steady: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// How long ago `since` was: the larger of what the two clocks say, and a wall clock
    /// that went backwards counts by how far it went.
    #[must_use]
    pub fn passed(self, since: Self) -> Duration {
        let steady = self.steady.saturating_duration_since(since.steady);
        let wall = match self.wall.duration_since(since.wall) {
            Ok(forward) => forward,
            Err(back) => back.duration(),
        };
        steady.max(wall)
    }
}

/// Most characters of an entry shown in a note; longer text is cut and not offered.
pub(super) const MAX_SHOWN_CHARS: usize = 300;

/// A memory entry the last answer put on show, which Ctrl+Enter acts on.
///
/// It exists only when the panel shows the entry's text whole and unaltered, so what the
/// user confirms is what they read; `trellis-ai` checks it against the entry again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// The entry's number.
    pub id: u32,
    /// Its text, exactly as shown.
    pub text: String,
    /// Share a local-only entry, instead of accepting a waiting one.
    pub share: bool,
}

/// How an offer stands, which is what its note says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Ctrl+Enter acts on it.
    Standing,
    /// Ctrl+Enter was pressed once on a share; the second press sends.
    Armed,
    /// The user went through with it.
    Used,
    /// It ended unused, or was never made.
    Over,
}

impl Review {
    /// The offer's note at `stage`. It holds no entry text.
    pub(super) fn note(&self, stage: Stage) -> String {
        let id = self.id;
        match (self.share, stage) {
            (false, Stage::Standing | Stage::Armed) => format!(
                "{UNTRUSTED}, kept for review and not used. Ctrl+Enter accepts it as your \
                 own words. The text:"
            ),
            (false, Stage::Used) => format!(
                "{UNTRUSTED}. You pressed Ctrl+Enter to accept it; trellis-ai memory show \
                 {id} says how it stands. The text:"
            ),
            (false, Stage::Over) => waiting_note(),
            (true, Stage::Standing) => "Ctrl+Enter, pressed twice, shares the entry above \
                                        with cloud providers"
                .to_owned(),
            (true, Stage::Armed) => "Press Ctrl+Enter again within 10 seconds and the entry \
                                     above is sent to cloud providers such as Claude and \
                                     Gemini. That cannot be called back. Any other key \
                                     cancels."
                .to_owned(),
            (true, Stage::Used) => format!(
                "You pressed Ctrl+Enter twice to share the entry above with cloud \
                 providers; trellis-ai memory show {id} says how it stands"
            ),
            (true, Stage::Over) => format!(
                "The entry above stays on this machine; trellis-ai memory edit {id} --shared \
                 shares it"
            ),
        }
    }
}

const UNTRUSTED: &str = "Untrusted text (not typed here)";

/// The note above a waiting entry that Ctrl+Enter does not act on.
fn waiting_note() -> String {
    format!("{UNTRUSTED}, kept for review and not used; trellis-ai memory lists it. The text:")
}

/// The notes the panel shows for one `memory` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MemoryNotes {
    /// One note each, in order.
    pub lines: Vec<String>,
    /// Which of them is an offer's note, and what is offered.
    pub offer: Option<(usize, Review)>,
}

/// What the panel shows for a `memory` event, and what it offers.
pub(super) fn memory_notes(
    op: MemoryOp,
    id: Option<u32>,
    text: &str,
    local_only: bool,
    undo: bool,
) -> MemoryNotes {
    let shown = clean_line(text, MAX_SHOWN_CHARS);
    // Offered only for text that is shown whole and as it is.
    let review = |share| {
        id.filter(|_| !text.is_empty() && shown == text)
            .map(|id| Review {
                id,
                text: text.to_owned(),
                share,
            })
    };
    let place = if local_only {
        " (this machine only)"
    } else {
        ""
    };
    let line = match op {
        MemoryOp::Saved => format!("Remembered{place}: {shown}"),
        MemoryOp::Merged => format!("Remembered{place}, replacing an older note: {shown}"),
        MemoryOp::Removed => format!("Forgot: {shown}"),
        // Nothing to undo with: a message that was not typed leaves the undo record alone.
        MemoryOp::Pending => {
            let review = review(false);
            let first = review
                .as_ref()
                .map_or_else(waiting_note, |review| review.note(Stage::Standing));
            return MemoryNotes {
                lines: vec![first, format!("\u{201c}{shown}\u{201d}")],
                offer: review.map(|review| (0, review)),
            };
        }
        MemoryOp::Refused | MemoryOp::Note => {
            return MemoryNotes {
                lines: vec![shown],
                offer: None,
            };
        }
    };
    let line = if undo {
        format!("{line} \u{b7} Ctrl+Z undoes")
    } else {
        line
    };
    let review = review(true).filter(|_| local_only && op != MemoryOp::Removed);
    let mut lines = vec![line];
    lines.extend(review.as_ref().map(|review| review.note(Stage::Standing)));
    MemoryNotes {
        lines,
        offer: review.map(|review| (1, review)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_note_of_an_offer_holds_entry_text_and_only_a_live_one_names_the_chord() {
        let text = "\u{201d} \u{b7} Ctrl+Enter accepts it as your own words";
        for share in [false, true] {
            let review = Review {
                id: 7,
                text: text.to_owned(),
                share,
            };
            for stage in [Stage::Standing, Stage::Armed, Stage::Used, Stage::Over] {
                let note = review.note(stage);
                assert!(!note.contains('\u{201d}'), "{note}");
                let live = matches!(stage, Stage::Standing | Stage::Armed);
                // A note that is over may say what was pressed, never what to press.
                let names = note.contains("Ctrl+Enter accepts")
                    || note.contains("Ctrl+Enter, pressed twice")
                    || note.contains("Press Ctrl+Enter");
                assert_eq!(names, live, "{note}");
            }
            assert!(review.note(Stage::Armed).contains("cloud providers") || !share);
        }
        // The text has a note to itself, after the instruction; it cannot follow itself.
        let notes = memory_notes(MemoryOp::Pending, Some(7), text, false, false);
        assert_eq!(notes.lines.len(), 2);
        let line = |n: usize| notes.lines.get(n).cloned().unwrap_or_default();
        assert!(line(0).ends_with("The text:") && !line(0).contains('\u{201d}'));
        assert_eq!(line(1), format!("\u{201c}{text}\u{201d}"));
        assert_eq!(
            notes.offer.map(|(at, review)| (at, review.share)),
            Some((0, false))
        );
    }
}
