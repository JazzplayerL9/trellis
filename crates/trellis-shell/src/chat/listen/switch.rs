//! Ending a spoken message from any thread, and remembering how it ended.
//!
//! The panel's event loop may be stuck, for example while it draws or waits for the disk. The
//! thread that hears the compositor's signals therefore closes the microphone itself, through
//! this. The event loop learns of the same signal later, asks here before every step whether
//! the message may still go on, and so cannot send what was cut off meanwhile.
//!
//! Only letting go of the key ends a message as one to send. Every other end is a [`Cut`], and
//! so is a tap: how long the chord was down comes with the signal.
//!
//! # Research
//! `PipeWire`'s and `systemd-logind`'s rule for shared devices is the same: whoever revokes
//! access does it, and only then tells the user of the device (`Session.PauseDevice`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use trellis_proto::chat_signal::ChatAction;

use super::super::control::Heard;
use super::TAP;
use super::recorder::{Recorder, Stopper};

/// An end the user did not mean as "send it".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cut {
    /// What was said stays in the message box until Enter.
    Keep,
    /// What was said is forgotten.
    Drop,
}

/// The spoken message under way.
#[derive(Debug)]
struct Message {
    number: u64,
    /// `Super+Ctrl+Space` started it.
    chord: bool,
    /// The user let go.
    released: bool,
    cut: Option<Cut>,
    microphone: Option<Stopper>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Privacy Blackout is on or the session locked, as the compositor last said.
    blocked: bool,
    /// Somebody else said so, and the compositor has not said otherwise since.
    claimed: bool,
    /// `Super+Ctrl+Space` is down, as last heard.
    chord: bool,
    message: Option<Message>,
}

impl Inner {
    fn cut(&mut self, how: Cut) {
        let Some(message) = &mut self.message else {
            return;
        };
        // After the user let go nothing is recorded, so nothing was cut off.
        if how == Cut::Keep && message.released {
            return;
        }
        message.cut = message.cut.max(Some(how));
        match (&message.microphone, how) {
            (Some(microphone), Cut::Keep) => microphone.finish(),
            (Some(microphone), Cut::Drop) => microphone.discard(),
            (None, _) => {}
        }
    }

    fn release(&mut self, held: Option<Duration>) {
        if held.is_some_and(|held| held < TAP) {
            // Now, because a busy event loop could get the sound before it hears of this.
            self.cut(Cut::Drop);
            return;
        }
        if let Some(message) = &mut self.message
            && message.cut.is_none()
        {
            message.released = true;
            if let Some(microphone) = &message.microphone {
                microphone.finish();
            }
        }
    }
}

/// Shared by the panel's event loop and the thread that hears the compositor.
#[derive(Debug, Clone, Default)]
pub struct Switch(Arc<Mutex<Inner>>);

impl Switch {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes note of a signal, before the event loop hears of it.
    pub fn hear(&self, Heard { signal, sure }: Heard) {
        let mut inner = self.inner();
        if signal.blackout == Some(true) || signal.locked == Some(true) {
            if sure {
                inner.blocked = true;
            } else {
                inner.claimed = true;
            }
            inner.cut(Cut::Drop);
        } else if sure && signal.blackout == Some(false) && signal.locked == Some(false) {
            inner.blocked = false;
            inner.claimed = false;
        }
        inner.chord = match signal.action {
            ChatAction::Talk => true,
            ChatAction::Status | ChatAction::Toggle => inner.chord,
            ChatAction::TalkEnd
            | ChatAction::TalkDrop
            | ChatAction::TalkKeep
            | ChatAction::Hide => false,
        };
        match signal.action {
            ChatAction::TalkEnd if inner.message.as_ref().is_some_and(|m| m.chord) => {
                let held = signal.held_ms.map(u64::from);
                inner.release(held.map(Duration::from_millis));
            }
            ChatAction::TalkKeep => inner.cut(Cut::Keep),
            ChatAction::TalkDrop | ChatAction::Hide => inner.cut(Cut::Drop),
            _ => {}
        }
        drop(inner);
    }

    /// Whether the microphone stays closed only because somebody other than the compositor said
    /// that Privacy Blackout or the lock is on.
    #[must_use]
    pub fn is_claimed(&self) -> bool {
        let inner = self.inner();
        inner.claimed && !inner.blocked
    }

    /// The user closed the panel in person: what others than the compositor said is forgotten.
    /// Without this a panel the compositor did not start could never listen again.
    pub fn forgive(&self) {
        self.inner().claimed = false;
    }

    /// Message `number` begins, by the chord or by something in the panel.
    pub fn begin(&self, number: u64, chord: bool) {
        self.inner().message = Some(Message {
            number,
            chord,
            released: false,
            cut: None,
            microphone: None,
        });
    }

    /// Opens the microphone for message `number` with `start`, unless it has ended already or
    /// may not be recorded. Nothing can come in between: a signal waits until it is open, and
    /// then closes it.
    ///
    /// # Errors
    /// What `start` says.
    pub fn open(
        &self,
        number: u64,
        start: impl FnOnce() -> Result<Recorder, String>,
    ) -> Result<Option<Recorder>, String> {
        let mut inner = self.inner();
        let (blocked, held) = (inner.blocked || inner.claimed, inner.chord);
        let Some(message) = inner.message.as_mut().filter(|m| m.number == number) else {
            return Ok(None);
        };
        if blocked || message.released || message.cut.is_some() || (message.chord && !held) {
            return Ok(None);
        }
        let recorder = start()?;
        message.microphone = Some(recorder.stopper());
        drop(inner);
        Ok(Some(recorder))
    }

    /// The user let go, and it was no tap.
    pub fn release(&self) {
        self.inner().release(None);
    }

    /// Ends the message under way without the user having let go.
    pub fn cut(&self, how: Cut) {
        self.inner().cut(how);
    }

    /// How message `number` was cut off, if it was. A message it does not know is over.
    #[must_use]
    pub fn cut_of(&self, number: u64) -> Option<Cut> {
        let inner = self.inner();
        match &inner.message {
            Some(message) if message.number == number => message.cut,
            _ => Some(Cut::Drop),
        }
    }
}
