//! Talking to the AI without its window (`[ai.workflow]`, [`trellis_proto::ai_workflow_config`]).
//!
//! `Super+Ctrl+Space` with the panel closed listens, sends and answers aloud, and nothing
//! appears: no surface is made, so the keyboard, the windows and the pointer stay where they
//! are. The conversation is the panel's own, complete when it is opened, also halfway through an
//! answer. Everything that protects the user is the panel's own as well, because it is the same
//! process doing the same things; only what the window would have shown is said in other ways:
//!
//! - **The microphone is open:** the mark "Listening", as always. No recording without it.
//! - **What was understood** is in the bar for a few seconds. A question that was misheard is
//!   stopped by a tap of the same keys.
//! - **What the AI does, that an answer was not seen, that something waits:** one word in the
//!   bar ([`super::presence`]).
//! - **What went wrong, or needs the user:** one short sentence of the panel's own ([`Remark`]),
//!   in the bar and, if answers are spoken here, aloud. None of it is the AI's words.
//!
//! What was said becomes a question of its own; a draft in the message box stays there. What may
//! not be sent without a look (`review`, a recording that was cut off, a proposal that waits, an
//! answer still running) goes into the message box instead, where Enter sends it.
//!
//! An approval is never given here. The card waits until the panel is opened, and its settle time
//! starts when it is drawn there.
//!
//! A tap of the keys stops the answer and its voice. Escape cannot: without a window it goes to
//! the window that has the keyboard, and taking it from there would need a grab.
//!
//! # Research
//! - **`Mumble`** (behaviour only): push to talk needs neither focus nor a window; a small sign
//!   shows that the microphone is open.
//! - The profiles: see [`trellis_proto::ai_workflow_config`]. No desktop standard covers how an
//!   assistant answers, so the marks are Trellis's own.

use std::time::{Duration, Instant};

use trellis_proto::ai_events::{AiErrorKind, AiEvent};
use trellis_proto::ai_workflow_config::ApprovalNotice;
use trellis_proto::chat_presence::{ChatActivity, ChatPresence, caption};

use super::app::App;
use super::listen::{Outcome, Status, TAP};
use super::listening::Talk;
use super::model::Phase;
use super::presence::Presence;
use super::thread::Next;

/// How long a caption stays.
const CAPTION_LASTS: Duration = Duration::from_secs(6);

/// What the panel says without its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Remark {
    /// Too short to be a message, with nothing to stop.
    Hold,
    /// The tap stopped an answer.
    Stopped,
    /// Nothing was said, or nothing that can be made out.
    NotHeard,
    /// The microphone is muted.
    Muted,
    /// Listening does not work, for a reason the panel explains.
    Deaf,
    /// Turned off, or a broken settings file.
    Off,
    /// The message before is still being worked out.
    Busy,
    /// The words are in the message box.
    Kept,
    /// The same, because it may have a secret in it.
    Secret,
    /// The question starts a new conversation.
    New,
    /// It goes to a conversation begun elsewhere.
    Elsewhere,
    /// The AI proposed something.
    Approve,
    /// Nothing can be said aloud.
    NoVoice,
    /// No AI could be reached.
    Unreachable,
    /// The answer failed.
    Failed,
}

impl Remark {
    const fn text(self) -> &'static str {
        match self {
            Self::Hold => "Keep the keys down while you speak.",
            Self::Stopped => "Stopped.",
            Self::NotHeard => "I didn't hear anything.",
            Self::Muted => "The microphone is muted.",
            Self::Deaf => "I can't listen. The chat says why.",
            Self::Off => "Listening is turned off in the settings.",
            Self::Busy => "One moment, I'm still working out what you said.",
            Self::Kept => "I wrote it down but didn't send it. It's in the chat.",
            Self::Secret => {
                "That may have a password or a key in it, so I didn't send it. It's in the chat."
            }
            Self::New => "This starts a new conversation.",
            Self::Elsewhere => "This goes to a newer conversation.",
            Self::Approve => "This needs your approval. Open the chat to see it.",
            Self::NoVoice => "I can't speak. The chat says why.",
            Self::Unreachable => "I can't reach the AI. The chat says why.",
            Self::Failed => "That didn't work. The chat says why.",
        }
    }

    /// Whether it is said aloud, too, where answers are. A tap asks for silence.
    const fn is_spoken(self) -> bool {
        !matches!(self, Self::Stopped | Self::NoVoice)
    }

    /// For what the listener has to say to somebody who has just pressed or let go.
    const fn of(talk: Talk) -> Self {
        match talk {
            Talk::Release(_) => Self::Hold,
            Talk::Press | Talk::Chord => Self::Busy,
        }
    }
}

/// What the panel knows about its life without a window.
#[allow(clippy::struct_excessive_bools)] // independent facts, not a state
#[derive(Debug)]
pub(super) struct Quiet {
    presence: Presence,
    /// The chord was pressed while the panel was closed, and it still is.
    talking: bool,
    /// The newest question came that way.
    asked: bool,
    /// The keys went down on an answer that a tap stops.
    stoppable: bool,
    /// An answer nobody has looked at.
    unseen: bool,
    /// Something in the panel other than a proposal waits for the user.
    waiting: bool,
    /// The user was told why this recording came to nothing.
    troubled: bool,
    /// Why the running answer failed, once it did.
    failure: Option<Remark>,
    caption: Option<(String, Instant)>,
    /// The screen is locked, as far as the panel was told.
    pub(super) locked: bool,
}

impl Quiet {
    pub(super) const fn new(presence: Presence) -> Self {
        Self {
            presence,
            talking: false,
            asked: false,
            stoppable: false,
            unseen: false,
            waiting: false,
            troubled: false,
            failure: None,
            caption: None,
            locked: false,
        }
    }

    /// A question is on its way; `quietly` if it was asked without the window.
    pub(super) const fn sent(&mut self, quietly: bool) {
        self.asked = quietly;
        self.failure = None;
    }

    /// The window closed: whatever still runs is not for the ear any more.
    pub(super) const fn end(&mut self) {
        (self.talking, self.asked) = (false, false);
    }

    /// The user has the conversation on screen.
    pub(super) fn seen(&mut self) {
        (self.unseen, self.waiting) = (false, false);
        self.hush();
    }

    /// Takes back the words in the bar.
    pub(super) fn hush(&mut self) {
        self.caption = None;
    }

    fn note(&mut self, text: &str) {
        self.caption = caption(text).map(|text| (text, Instant::now() + CAPTION_LASTS));
    }
}

impl App {
    /// Whether the user talks to the AI without its window.
    pub(super) const fn is_quiet(&self) -> bool {
        self.panel.is_none() && self.quiet.talking
    }

    /// Whether the newest answer is read aloud, as far as `[ai.workflow]` goes.
    pub(super) fn speaks(&self) -> bool {
        let workflow = &self.settings.workflow;
        if self.quiet.asked {
            workflow.chord().speak
        } else {
            self.panel.is_some() && workflow.panel_speaks()
        }
    }

    /// `Super+Ctrl+Space` went down.
    pub(super) fn chord_down(&mut self) {
        if self.panel.is_none() {
            self.read_settings();
            self.quiet.troubled = false;
            self.quiet.stoppable =
                self.model.phase() == Phase::Running || self.speaker.speaks_until().is_some();
            if self.settings.workflow.chord().window {
                self.open();
            } else {
                self.quiet.talking = true;
            }
        }
        self.talk(Talk::Chord);
    }

    /// `Super+Ctrl+Space` went up after `held`.
    pub(super) fn chord_up(&mut self, held: Option<Duration>) {
        let stops = std::mem::take(&mut self.quiet.stoppable);
        if self.is_quiet() && stops && held.is_some_and(|held| held < TAP) {
            self.hold.lift();
            self.cancel_talk();
            self.stop_run();
            self.speaker.stop();
            self.remark(Remark::Stopped);
            return;
        }
        self.talk(Talk::Release(held));
    }

    /// Says `remark` where the panel is closed; an open one has its own words.
    pub(super) fn remark(&mut self, remark: Remark) {
        if !self.is_quiet() || self.model.blackout() || self.quiet.locked {
            return;
        }
        self.quiet.note(remark.text());
        // Not into the open microphone.
        if remark.is_spoken()
            && self.settings.workflow.chord().speak
            && !self.listener.is_active()
            && let Err(why) = self.speaker.tell(&self.settings.voice, remark.text())
        {
            self.voice_failed(&why);
        }
    }

    /// The voice does not work, because of `why`.
    pub(super) fn voice_failed(&mut self, why: &str) {
        self.model.set_notice(why);
        self.remark(Remark::NoVoice);
        self.dirty = true;
    }

    /// The user cannot talk, for the reason in the panel's footer.
    pub(super) fn refuse_quietly(&mut self) {
        if self.is_quiet() {
            self.quiet.waiting = true;
            self.remark(if self.settings.voice.listen {
                Remark::Deaf
            } else {
                Remark::Off
            });
        }
    }

    /// Says what the listener's `outcome` of `talk` would have shown.
    pub(super) fn remark_outcome(&mut self, talk: Option<Talk>, outcome: &Outcome) {
        if !self.is_quiet() {
            return;
        }
        if let Outcome::Notice(_) = outcome {
            self.remark(talk.map_or(Remark::NotHeard, Remark::of));
        } else if let Status::Trouble { muted, .. } = self.listener.status(Instant::now()) {
            // Once: the listener stays in trouble until the next press.
            if !std::mem::replace(&mut self.quiet.troubled, true) {
                self.quiet.waiting = true;
                self.remark(if muted { Remark::Muted } else { Remark::Deaf });
            }
        }
    }

    /// What the user said without the window: a question of its own, unless `why` they have to
    /// look at it first.
    pub(super) fn heard_quietly(&mut self, text: &str, why: Option<&str>) {
        let running = self.model.phase() != Phase::Idle;
        if why.is_some() || running {
            self.keep_words(text);
            let still = "Not sent, because an answer was under way. Enter sends it.";
            self.model.set_notice(why.unwrap_or(still));
            return;
        }
        // Saying it again is no answer: nobody has read the reason.
        if self.secret_going_out(text).is_some() {
            self.wait_with(text, Remark::Secret);
            return;
        }
        self.look_at_thread();
        let first = match self.model.thread.next() {
            Next::Fresh { .. } => Some(Remark::New),
            Next::Newer { .. } => Some(Remark::Elsewhere),
            Next::Same | Next::Continue | Next::Previous => None,
        };
        // Said below, as soon as the question is on its way.
        self.model.thread.shown();
        let draft = std::mem::take(&mut self.model.editor);
        self.model.editor.append(text);
        self.send();
        let left = std::mem::take(&mut self.model.editor);
        self.model.editor.restore(draft, &left);
        if !left.text().trim().is_empty() {
            self.keep_words(left.text());
            return;
        }
        if self.model.phase() == Phase::Idle {
            // Not even begun.
            self.answer_ended();
            return;
        }
        if let Some(first) = first {
            self.remark(first);
            self.quiet
                .note(&format!("{} \u{201c}{text}\u{201d}", first.text()));
        } else {
            self.quiet.note(&format!("\u{201c}{text}\u{201d}"));
        }
    }

    /// Leaves `text` in the message box, and says so.
    fn keep_words(&mut self, text: &str) {
        self.wait_with(text, Remark::Kept);
    }

    fn wait_with(&mut self, text: &str, why: Remark) {
        self.model.editor.append(text);
        self.quiet.waiting = true;
        self.remark(why);
    }

    /// Takes note of an `event` of the running answer.
    pub(super) const fn note_failure(&mut self, event: &AiEvent) {
        if let AiEvent::Error { kind, .. } = event {
            self.quiet.failure = Some(match kind {
                AiErrorKind::Unavailable => Remark::Unreachable,
                AiErrorKind::Blackout | AiErrorKind::Failed => Remark::Failed,
            });
        }
    }

    /// The answer has ended.
    pub(super) fn answer_ended(&mut self) {
        let failure = self.quiet.failure.take();
        if self.panel.is_some() || self.model.was_stopped() {
            return;
        }
        self.quiet.unseen = true;
        if self.quiet.asked && self.model.has_failed() {
            self.remark(failure.unwrap_or(Remark::Failed));
        }
    }

    /// A proposal waits, and the panel is closed. One for a question from the panel, which the
    /// user has closed since, only gets its mark in the bar.
    pub(super) fn call_for_approval(&mut self) {
        if !self.is_quiet() || !self.quiet.asked {
            return;
        }
        match self.settings.workflow.chord().approval {
            ApprovalNotice::Open => self.open(),
            // Whether it is spoken is decided there.
            ApprovalNotice::Say => self.remark(Remark::Approve),
            ApprovalNotice::Mark => self.quiet.note(Remark::Approve.text()),
        }
    }

    /// Brings the bar in line. Returns when to look again at the latest.
    pub(super) fn show_presence(&mut self) -> Option<Duration> {
        let now = Instant::now();
        self.quiet.caption.take_if(|(_, until)| *until <= now);
        let hidden = self.panel.is_some() || self.model.blackout() || self.quiet.locked;
        let speaks = self.speaker.speaks_until();
        let caption = self.quiet.caption.as_ref();
        let wake = speaks.into_iter().chain(caption.map(|(_, until)| *until));
        let wake = wake.min().filter(|_| !hidden);
        let chat = if hidden {
            ChatPresence::default()
        } else {
            let thinks = (self.model.phase() == Phase::Running && !self.has_card())
                || self.listener.status(now) == Status::Recognising;
            ChatPresence {
                activity: if speaks.is_some() {
                    ChatActivity::Speaking
                } else if thinks {
                    ChatActivity::Thinking
                } else {
                    ChatActivity::Idle
                },
                needs_you: self.has_card() || self.quiet.waiting,
                unseen: self.quiet.unseen,
                caption: caption.map(|(text, _)| text.clone()),
            }
        };
        self.quiet.presence.show(chat);
        wake.map(|at| at.saturating_duration_since(now) + Duration::from_millis(5))
    }
}
