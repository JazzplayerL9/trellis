//! Which conversation the next question goes to, said before it is sent.
//!
//! After `[ai] idle_minutes` without a question or an answer the next question starts a new
//! conversation. A bar above the message box says so (`thread_bar`), and Ctrl+O or its
//! button goes on with the old one instead. The same key goes back to the conversation before
//! the current one at any other time. See [`trellis_proto::ai_conversation`] for the rules both
//! programs share; `trellis-ai` moves the conversations, when the question is sent.
//!
//! # Said first
//! What the bar says is what happens: [`Thread::next`] is read by the drawing and by the
//! sending. If the time ran out so recently that no frame has shown it (the lid was just opened,
//! say), the message stays in the box and the bar appears; the next Enter sends it.
//!
//! # Nothing is lost
//! Time passing changes only this answer. The messages on show, the draft, a running reply and
//! a waiting proposal stay as they are, and while there is a reply or a proposal the answer does
//! not change at all: they belong to the conversation under way. That also keeps the buttons of
//! a proposal in their place.
//!
//! # Workshop chats
//! A workshop chat ([`super::workshop`]) belongs to its project folder and goes on until the user
//! ends it with Ctrl+N; none of this applies there. After `/chat` it applies again.
//!
//! # The key
//! Ctrl+O was free. It decides nothing about a proposal or a memory entry, does not repeat, and
//! calls off a share that waits for its second press, as any key does. With Control held for
//! push-to-talk it does the same thing: the words then go where the bar says.

use std::path::PathBuf;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use trellis_proto::ai_conversation::{
    Kept, can_go_back, forget_old, has_ended, limit as limit_of, since,
};
use trellis_proto::clock::Clock;
use trellis_proto::xdg::{BaseDir, trellis_path};

use super::app::App;
use super::model::Phase;

/// How often an open panel looks at the clock, the folder and the setting.
const LOOK: Duration = Duration::from_secs(10);

const HOUR: Duration = Duration::from_hours(1);

/// Where the next question goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Next {
    /// To the conversation under way, as always: nothing to say.
    #[default]
    Same,
    /// To a new one, because the last one ended. `back`: the user can go on with that instead.
    Fresh {
        /// It is still there.
        back: bool,
    },
    /// To the one under way, which is not the one on show: a question from elsewhere (a terminal,
    /// the drawer) started it. `back`: the one on show can still be gone back to.
    Newer {
        /// It is the one before.
        back: bool,
    },
    /// To the one that ended, because the user wants that.
    Continue,
    /// To the one before the current one, because the user wants that.
    Previous,
}

impl Next {
    /// What stands between the messages where the conversation changes.
    #[must_use]
    pub const fn mark(self) -> Option<&'static str> {
        match self {
            Self::Same | Self::Continue => None,
            Self::Fresh { back: true } => {
                Some("New conversation. Ctrl+O goes back to the one before.")
            }
            Self::Fresh { back: false } => Some("New conversation."),
            Self::Newer { .. } => Some("The conversation that was started elsewhere."),
            Self::Previous => Some("Back in the earlier conversation."),
        }
    }

    /// What the button in the bar does.
    #[must_use]
    pub const fn button(self) -> Option<&'static str> {
        match self {
            Self::Same | Self::Fresh { back: false } | Self::Newer { back: false } => None,
            Self::Newer { back: true } => Some("Go back to the one above (Ctrl+O)"),
            Self::Fresh { back: true } => Some("Continue the old one (Ctrl+O)"),
            Self::Continue => Some("Start a new one (Ctrl+O)"),
            Self::Previous => Some("Stay in this one (Ctrl+O)"),
        }
    }
}

/// What the user chose with Ctrl+O.
#[derive(Debug, Clone, Copy)]
struct Choice {
    what: Next,
    at: Clock,
    /// The number of the conversation it was about. Another one may take its place, and then
    /// the choice says nothing about that one.
    id: Option<u64>,
}

/// The answer, and what it is made from.
#[derive(Debug, Clone, Default)]
pub struct Thread {
    kept: Kept,
    limit: Option<Duration>,
    /// When the last answer shown here ended.
    answered: Option<Clock>,
    /// The number of the conversation on show.
    on_show: Option<u64>,
    /// What the user chose. It lasts as long as a conversation does.
    chosen: Option<Choice>,
    /// The conversation the question that was just sent is meant for, if it is known.
    meant: Option<u64>,
    next: Next,
    /// It changed, and no frame has shown it since.
    untold: bool,
}

impl Thread {
    /// Where the next question goes.
    #[must_use]
    pub const fn next(&self) -> Next {
        self.next
    }

    /// What the bar says, if anything.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        Some(match self.next {
            Next::Same => return None,
            Next::Fresh { .. } => {
                let minutes = self.limit.unwrap_or_default().as_secs() / 60;
                let passed = if minutes == 1 {
                    "A minute has passed".to_owned()
                } else {
                    format!("{minutes} minutes have passed")
                };
                format!("{passed}, so your next question starts a new conversation.")
            }
            Next::Newer { .. } => {
                "Another question started a newer conversation. Your next question \
                                   goes there."
                    .to_owned()
            }
            Next::Continue => "Your next question continues the old conversation.".to_owned(),
            Next::Previous => "Your next question goes back to the conversation before.".to_owned(),
        })
    }

    /// Takes what is in the folder and the setting at `now`. Returns whether the answer changed.
    pub fn look(&mut self, kept: Kept, limit: Option<Duration>, now: Clock) -> bool {
        (self.kept, self.limit) = (kept, limit);
        self.settle(now)
    }

    fn settle(&mut self, now: Clock) -> bool {
        let next = self.work_out(now);
        let changed = next != self.next;
        if changed {
            (self.next, self.untold) = (next, true);
        }
        changed
    }

    fn work_out(&mut self, now: Clock) -> Next {
        let there = |last: Option<_>| last.is_some_and(|l| can_go_back(l, self.limit, now.wall));
        if let Some(Choice { what, at, id }) = self.chosen {
            let possible = match what {
                Next::Previous => there(self.kept.previous) && self.kept.previous_id == id,
                _ => self.kept.current.is_some() && self.kept.current_id == id,
            };
            if possible && !has_ended(now.passed(at), self.limit) {
                return what;
            }
            self.chosen = None;
        }
        let here = self.answered.map(|at| now.passed(at));
        let idle = match (self.kept.current, here) {
            (Some(last), here) => {
                let noted = since(last, now.wall);
                here.map_or(noted, |here| here.min(noted))
            }
            // Forgotten meanwhile, and yet its messages are on show.
            (None, Some(here)) => here,
            (None, None) => return Next::Same,
        };
        // The one on show was put away, and can be fetched back.
        let away = self.kept.previous_id == self.on_show && there(self.kept.previous);
        match (has_ended(idle, self.limit), self.is_elsewhere()) {
            (true, true) => Next::Fresh { back: away },
            (true, false) => Next::Fresh {
                back: there(self.kept.current),
            },
            (false, true) => Next::Newer { back: away },
            (false, false) => Next::Same,
        }
    }

    /// Whether the current conversation is another one than the one on show.
    fn is_elsewhere(&self) -> bool {
        self.on_show
            .is_some_and(|id| self.kept.current_id.is_some_and(|c| c != id))
    }

    /// The user wants the other conversation.
    ///
    /// # Errors
    /// Why there is no other, for the user.
    pub fn switch(&mut self, now: Clock) -> Result<(), &'static str> {
        let previous = self.kept.previous;
        let what = match self.next {
            // "The old one" is what the user sees.
            Next::Fresh { back: true } if self.is_elsewhere() => Some(Next::Previous),
            Next::Fresh { back: true } => Some(Next::Continue),
            Next::Fresh { back: false } => return Err("The last conversation is gone"),
            Next::Continue | Next::Previous => None,
            Next::Newer { back: false } => return Err("The conversation above is gone"),
            Next::Newer { back: true } => Some(Next::Previous),
            Next::Same if previous.is_some_and(|l| can_go_back(l, self.limit, now.wall)) => {
                Some(Next::Previous)
            }
            Next::Same => return Err("There is no earlier conversation to go back to"),
        };
        self.chosen = what.map(|what| Choice {
            what,
            at: now,
            id: if what == Next::Previous {
                self.kept.previous_id
            } else {
                self.kept.current_id
            },
        });
        self.settle(now);
        self.untold = false;
        Ok(())
    }

    /// Whether the user has been told where a question sent now goes.
    #[must_use]
    pub const fn is_told(&self) -> bool {
        !self.untold
    }

    /// A frame with the bar was drawn.
    pub const fn shown(&mut self) {
        self.untold = false;
    }

    /// A question was sent: its conversation is the current one now.
    pub const fn sent(&mut self) {
        self.meant = match self.next {
            Next::Same | Next::Continue => self.on_show,
            // They change the conversation anyway.
            Next::Fresh { .. } | Next::Newer { .. } | Next::Previous => None,
        };
        (self.chosen, self.next, self.untold) = (None, Next::Same, false);
    }

    /// The question went to conversation `id`, which is on show now. Returns whether that is
    /// where the user was told it would go: somebody else may have moved it at the last moment.
    pub fn arrived(&mut self, id: u64) -> bool {
        self.on_show = Some(id);
        self.meant.take().is_none_or(|meant| meant == id)
    }

    /// The answer to it ended.
    pub const fn answered(&mut self, now: Clock) {
        self.answered = Some(now);
    }

    /// The user asked for a new conversation; there is no old one any more.
    pub const fn reset(&mut self) {
        (self.answered, self.on_show) = (None, None);
        self.sent();
    }
}

/// The folder of the conversations.
fn folder() -> Option<PathBuf> {
    trellis_path(BaseDir::State, "ai")
}

impl App {
    /// Whether time may change where the next question goes.
    fn is_thread_open(&self) -> bool {
        (self.panel.is_some() || self.is_quiet())
            && self.model.phase() == Phase::Idle
            && !self.has_card()
            && !self.model.blackout()
            && !self.model.is_fresh()
            && self.model.workshop().is_none()
            && !self.listener.is_active()
    }

    /// Looks where the next question would go now.
    pub(super) fn look_at_thread(&mut self) {
        if !self.is_thread_open() {
            return;
        }
        let now = Clock::now();
        self.thread_seen = Some(now);
        self.settings.read_idle_minutes();
        let limit = limit_of(self.settings.idle_minutes);
        let kept = folder().map_or_else(Kept::default, |dir| Kept::read(&dir));
        if self.model.thread.look(kept, limit, now) {
            self.dirty = true;
        }
    }

    /// The answer to a question from here ended, so another one may go elsewhere.
    pub(super) const fn recheck_thread(&mut self) {
        self.thread_seen = None;
    }

    /// Looks if it is time to, and says when to look again.
    pub(super) fn thread_wait(&mut self) -> Option<Duration> {
        if self.panel.is_none() || !self.is_thread_open() {
            return None;
        }
        let passed = self.thread_seen.map(|at| Clock::now().passed(at));
        let left = passed.map_or(Duration::ZERO, |passed| LOOK.saturating_sub(passed));
        if !left.is_zero() {
            return Some(left);
        }
        self.look_at_thread();
        Some(LOOK)
    }

    /// Whether the message in the box may be sent: the user has been told where it goes.
    pub(super) fn thread_is_told(&mut self) -> bool {
        self.look_at_thread();
        let told = self.model.thread.is_told();
        if !told {
            self.say("Not sent yet: see above. Enter sends it.");
        }
        told
    }

    /// Ctrl+O or the button in the bar.
    pub(super) fn switch_thread(&mut self) {
        self.look_at_thread();
        let refused = if self.has_card() {
            Some("Decide about the proposal first")
        } else if self.model.phase() != Phase::Idle {
            Some("Still answering. Ctrl+. stops it.")
        } else if self.model.workshop().is_some() {
            Some("This project has one conversation. /chat goes back to the normal one.")
        } else if self.model.is_fresh() {
            Some("Your next question starts a new conversation, as you asked")
        } else {
            self.model.thread.switch(Clock::now()).err()
        };
        if let Some(why) = refused {
            self.say(why);
        }
        self.dirty = true;
    }

    /// Has [`Self::forget_old_threads`] happen while the panel is closed, too.
    pub(super) fn forget_threads_hourly(&self) {
        let timer = Timer::from_duration(HOUR);
        let again = |_, (): &mut (), app: &mut Self| {
            app.forget_old_threads();
            TimeoutAction::ToDuration(HOUR)
        };
        if let Err(err) = self.handle.insert_source(timer, again) {
            tracing::warn!(error = %err.error, "old conversations go only when the panel opens");
        }
    }

    /// Deletes the conversations that are too old to go back to.
    pub(super) fn forget_old_threads(&mut self) {
        self.settings.read_idle_minutes();
        let limit = limit_of(self.settings.idle_minutes);
        let Some(dir) = folder().filter(|dir| dir.is_dir()) else {
            return;
        };
        if let Err(error) = forget_old(&dir, limit, std::time::SystemTime::now()) {
            tracing::warn!(%error, "cannot delete an old conversation");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_mins(1);
    const HALF: Option<Duration> = Some(Duration::from_mins(30));
    const OLD: Next = Next::Fresh { back: true };

    fn at(start: Clock, minutes: u32) -> Clock {
        Clock {
            steady: start.steady + MIN * minutes,
            wall: start.wall + MIN * minutes,
        }
    }

    fn kept(current: Option<Clock>, previous: Option<Clock>) -> Kept {
        Kept {
            current: current.map(|c| c.wall),
            previous: previous.map(|c| c.wall),
            ..Kept::default()
        }
    }

    #[test]
    fn it_ends_after_the_limit_and_says_so() {
        let start = Clock::now();
        let mut t = Thread::default();
        let one = kept(Some(start), None);
        assert!(!t.look(one, HALF, at(start, 29)));
        assert_eq!((t.next(), t.text()), (Next::Same, None));
        assert!(t.is_told());
        assert!(t.look(one, HALF, at(start, 30)));
        assert_eq!(t.next(), OLD);
        assert!(!t.is_told(), "no frame has shown it");
        t.shown();
        assert!(t.is_told());
        let text = t.text().unwrap_or_default();
        assert!(text.starts_with("30 minutes") && text.contains("starts a new conversation"));
        assert!(!t.look(one, HALF, at(start, 40)), "said once is enough");
        assert!(t.is_told());
        // The setting changed, or it was used from a terminal.
        assert!(t.look(one, None, at(start, 40)));
        assert_eq!(t.next(), Next::Same);
        t.look(one, HALF, at(start, 40));
        assert!(!t.is_told(), "it has to be shown again");
        t.look(kept(Some(at(start, 39)), None), HALF, at(start, 40));
        assert_eq!(t.next(), Next::Same);
        assert!(!t.is_told(), "nor may it go on with the old one unsaid");
    }

    #[test]
    fn sleep_counts_and_an_answer_shown_here_does_too() {
        let start = Clock::now();
        let asleep = Clock {
            steady: start.steady + MIN,
            wall: start.wall + MIN * 60,
        };
        let mut t = Thread::default();
        t.answered(start);
        t.look(kept(Some(start), None), HALF, asleep);
        assert_eq!(t.next(), OLD);
        // A long answer that was stopped: the note is older than its end.
        let mut t = Thread::default();
        t.answered(at(start, 25));
        t.look(kept(Some(start), None), HALF, at(start, 35));
        assert_eq!(t.next(), Next::Same);
        t.look(kept(Some(start), None), HALF, at(start, 55));
        assert_eq!(t.next(), OLD);
    }

    #[test]
    fn one_key_goes_there_and_back() {
        let start = Clock::now();
        let mut t = Thread::default();
        let now = at(start, 31);
        t.look(kept(Some(start), Some(start)), HALF, now);
        for next in [Next::Continue, OLD, Next::Continue] {
            assert_eq!(t.switch(now), Ok(()));
            assert_eq!(t.next(), next);
        }
        assert!(t.is_told(), "the user chose it");
        // The choice does not outlast a conversation.
        t.look(kept(Some(start), None), HALF, at(start, 60));
        assert_eq!(t.next(), Next::Continue);
        t.look(kept(Some(start), None), HALF, at(start, 61));
        assert_eq!(t.next(), OLD);
        assert!(!t.is_told());

        // In a conversation it goes to the one before.
        t.sent();
        t.look(kept(Some(now), Some(start)), HALF, now);
        for next in [Next::Previous, Next::Same, Next::Previous] {
            assert_eq!(t.switch(now), Ok(()));
            assert_eq!(t.next(), next);
        }
        t.look(kept(Some(now), None), HALF, now);
        assert_eq!(t.next(), Next::Same, "it is gone");
        assert!(t.switch(now).is_err());
    }

    #[test]
    fn a_conversation_from_elsewhere_is_announced() {
        let start = Clock::now();
        let now = at(start, 1);
        let with = |current, previous| Kept {
            current_id: Some(current),
            previous_id: previous,
            ..kept(Some(start), previous.map(|_| start))
        };
        let mut t = Thread::default();
        assert!(!t.look(with(1, None), HALF, now), "nothing is on show");
        assert!(t.arrived(1), "nobody said another one");
        assert!(!t.look(with(1, None), HALF, now));
        // A terminal asked, after a while.
        assert!(t.look(with(2, Some(1)), HALF, now));
        assert_eq!(t.next(), Next::Newer { back: true });
        assert!(!t.is_told() && t.next().mark().is_some());
        assert_eq!(t.switch(now), Ok(()));
        assert_eq!(t.next(), Next::Previous);
        assert_eq!(t.switch(now), Ok(()));
        t.look(with(3, Some(2)), HALF, now);
        assert_eq!(t.next(), Next::Newer { back: false });
        assert!(t.switch(now).is_err(), "that would be yet another one");
        t.look(with(3, Some(2)), HALF, at(start, 30));
        let gone = Next::Fresh { back: false };
        assert_eq!(t.next(), gone, "the one on show is not there any more");
    }

    /// The user looks at 1 and chose about 1; a terminal puts it away and starts 2.
    #[test]
    fn a_choice_is_about_one_conversation_only() {
        let start = Clock::now();
        let with = |current: (u64, u32), previous: Option<u64>| Kept {
            current_id: Some(current.0),
            previous_id: previous,
            ..kept(Some(at(start, current.1)), previous.map(|_| start))
        };
        let now = at(start, 31);
        for on_show in [None, Some(1)] {
            let mut t = Thread::default();
            on_show.map(|id| t.arrived(id));
            t.look(with((1, 0), Some(7)), HALF, now);
            assert_eq!(t.next(), OLD);
            assert_eq!(t.switch(now), Ok(()));
            assert_eq!(t.next(), Next::Continue);
            t.look(with((2, 31), Some(1)), HALF, now);
            let newer = Next::Newer { back: true };
            assert_eq!(t.next(), on_show.map_or(Next::Same, |_| newer));
            assert!(!t.is_told(), "before anything is sent");
        }
        // The same for going back: another one is the one before now.
        let mut t = Thread::default();
        t.arrived(1);
        t.look(with((1, 31), Some(7)), HALF, now);
        assert_eq!(t.switch(now), Ok(()));
        assert_eq!(t.next(), Next::Previous);
        t.look(with((1, 31), Some(8)), HALF, now);
        assert_eq!(t.next(), Next::Same);
        assert!(!t.is_told());
    }

    /// The one started elsewhere ended, too. "The old one" is still the one the user sees.
    #[test]
    fn going_on_never_means_one_the_user_has_not_seen() {
        let start = Clock::now();
        let now = at(start, 40);
        for (previous, back) in [(1, true), (7, false)] {
            let mut t = Thread::default();
            t.arrived(1);
            let kept = Kept {
                current_id: Some(2),
                previous_id: Some(previous),
                ..kept(Some(start), Some(start))
            };
            t.look(kept, HALF, now);
            assert_eq!(t.next(), Next::Fresh { back });
            assert_eq!(t.switch(now).is_ok(), back);
            assert_eq!(t.next() == Next::Previous, back);
        }
    }

    #[test]
    fn a_question_that_went_elsewhere_is_noticed() {
        let mut t = Thread::default();
        t.sent();
        assert!(t.arrived(1), "the first one");
        t.sent();
        assert!(t.arrived(1));
        t.sent();
        assert!(!t.arrived(2), "moved at the last moment");
        t.sent();
        assert!(t.arrived(2), "that one is on show now");
        t.reset();
        assert!(t.arrived(3), "Ctrl+N");
    }

    #[test]
    fn what_is_gone_is_not_offered() {
        let start = Clock::now();
        let mut t = Thread::default();
        assert!(!t.look(Kept::default(), HALF, at(start, 90)), "none yet");
        let day = 24 * 60 + 30;
        t.look(kept(Some(start), None), HALF, at(start, day));
        assert_eq!(t.next(), Next::Fresh { back: false });
        assert_eq!(t.next().button(), None);
        assert!(t.switch(at(start, day)).is_err());
        // Deleted while its messages are still on show.
        t.answered(start);
        t.look(Kept::default(), HALF, at(start, day));
        assert_eq!(t.next(), Next::Fresh { back: false });
        t.reset();
        t.look(Kept::default(), HALF, at(start, day));
        assert_eq!(t.next(), Next::Same, "Ctrl+N");
    }
}
