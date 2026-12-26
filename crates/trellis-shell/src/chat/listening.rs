//! Talking to the AI, connected to the panel: keys, the button, signals, and what happens with
//! the text. The recording itself is [`super::listen`]'s.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::process::{DumpableBehavior, set_dumpable_behavior};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};

use trellis_proto::chat_signal::event_ms;

use super::app::{App, Incoming};
use super::listen::engine::Program;
use super::listen::program::system;
use super::listen::publish::Listening;
use super::listen::recorder::default_command;
use super::listen::{Event, Listener, Outcome};

/// Overrides the program that records; it gets no arguments. Debug builds only (tests).
const RECORD_COMMAND_ENV: &str = "TRELLIS_RECORD_CMD";

/// Overrides the program that unmutes the microphone. Debug builds only (tests).
const UNMUTE_COMMAND_ENV: &str = "TRELLIS_UNMUTE_CMD";

/// How often the banner is refreshed while the microphone is open.
const TICK: Duration = Duration::from_millis(100);

/// What the user holds down in the panel to talk.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Held {
    /// This key, and the time of the event it went down with.
    pub(super) key: Option<(u32, u32)>,
    /// The button "Hold to talk", and the same for it.
    pub(super) button: Option<u32>,
    /// The time of the last press of the pointer's button.
    pub(super) clicked: u32,
}

/// What the user did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Talk {
    /// Pressed the panel's key or its button.
    Press,
    /// Pressed `Super+Ctrl+Space`.
    Chord,
    /// Let go of it, after this long by the times of the events.
    Release(Option<Duration>),
}

impl Talk {
    /// Let go at `up`, after having pressed at `down`, both in event time.
    pub(super) fn release(down: u32, up: u32) -> Self {
        Self::Release(Some(Duration::from_millis(event_ms(down, up).into())))
    }
}

/// What to say instead of sending what was heard. `cut`: something else than letting go ended
/// it. `card`: a command waited for the user's decision meanwhile, and a question would withdraw
/// it. `draft`: there was text in the message box already, typed or kept from another time, and
/// the user has not said that it is to be sent. `None`: send it.
const fn why_wait([cut, card, draft, review]: [bool; 4]) -> Option<&'static str> {
    if cut {
        Some("Listening was cut off, so this was not sent. Enter sends it.")
    } else if card {
        Some("Not sent, because a command came up. Enter sends it and drops the command.")
    } else if draft {
        Some("Added to what was in the box. Enter sends it all.")
    } else if review {
        Some("Enter sends it")
    } else {
        None
    }
}

/// While this lives, a crash of the panel leaves no core dump and other programs of the user
/// cannot read its memory: it holds what the user said.
///
/// `/proc/PID/exe` cannot be read by them either, and the supervisor reads it to check who
/// connects. So this may only begin after the supervisor has answered, and must end before the
/// next connection. Programs started meanwhile are not affected (`execve(2)`).
#[derive(Debug)]
pub(super) struct Undumpable(());

impl Undumpable {
    fn new() -> Self {
        Self::set(DumpableBehavior::NotDumpable);
        Self(())
    }

    fn set(to: DumpableBehavior) {
        if let Err(err) = set_dumpable_behavior(to) {
            tracing::warn!(error = %err, "core dumps of the panel cannot be switched");
        }
    }
}

impl Drop for Undumpable {
    fn drop(&mut self) {
        Self::set(DumpableBehavior::Dumpable);
    }
}

/// The panel's listener; its events go to `sender`.
pub(super) fn listener(sender: &Sender<Incoming>) -> Listener {
    let sender = sender.clone();
    Listener::new(
        own_command(RECORD_COMMAND_ENV).unwrap_or_else(default_command),
        Arc::new(Program::from_config(
            &trellis_proto::ai_voice_config::AiVoiceConfig::default(),
            None,
        )),
        Arc::new(move |number, event| {
            let _ = sender.send(Incoming::Spoken(number, event));
        }),
    )
}

/// The program the variable `env` names, if any. A release build does not look: whatever can
/// set a variable for the panel could otherwise take the microphone's place.
fn own_command(env: &str) -> Option<Vec<String>> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let program = std::env::var(env).ok().filter(|p| !p.is_empty())?;
    Some(vec![program])
}

impl App {
    /// Takes `[ai.voice]` as it is now.
    pub(super) fn configure_listening(&mut self) {
        let home = std::env::var_os("HOME");
        let engine = Program::from_config(&self.settings.voice, home.as_deref().map(Path::new));
        self.listener.set_engine(Arc::new(engine));
        self.model.can_listen = self.settings.voice.listen;
    }

    /// Starts or ends a spoken message.
    pub(super) fn talk(&mut self, talk: Talk) {
        let now = Instant::now();
        // For the rule that Ctrl+Enter needs a quiet keyboard; the chord does not come as a key.
        self.last_key = Some(now);
        if matches!(talk, Talk::Release(_)) {
            self.hold.lift();
            self.settle_hold();
        } else {
            self.hold.press();
            // The bar shows Privacy Blackout to somebody without the window.
            if self.model.blackout() || (self.panel.is_none() && !self.is_quiet()) {
                return;
            }
            self.model.clear_notice();
            // Like any key: a share that waits for its second press is called off.
            self.model.disarm();
            self.read_settings();
            self.look_at_thread();
            if let Some(why) = self.settings.why_deaf() {
                self.model.set_notice(why);
                self.refuse_quietly();
                self.dirty = true;
                return;
            }
            if self.listener.switch().is_claimed() {
                self.model.set_notice(
                    "Not while the screen is locked. If it is not: Esc, then open this again",
                );
                self.refuse_quietly();
                self.dirty = true;
                return;
            }
        }
        let outcome = match talk {
            Talk::Press => self.listener.press(now, false),
            Talk::Chord => self.listener.press(now, true),
            Talk::Release(held) => self.listener.release(now, held),
        };
        self.remark_outcome(Some(talk), &outcome);
        self.on_outcome(outcome);
    }

    /// Drops a spoken message under way, with its sound. Returns whether there was one.
    pub(super) fn cancel_talk(&mut self) -> bool {
        let active = self.listener.cancel();
        self.show_listening();
        active
    }

    /// Something else than letting go ended it: the text will wait in the message box.
    pub(super) fn keep_talk(&mut self) {
        self.hold.lift();
        self.listener.keep();
        self.show_listening();
    }

    /// Something came from the microphone or the recogniser.
    pub(super) fn on_spoken(&mut self, number: u64, event: Event) {
        // The supervisor has looked at this process by now, which it could not afterwards.
        if matches!(event, Event::Shown(Ok(()))) {
            self.undumpable = Some(Undumpable::new());
        }
        let outcome = self.listener.on_event(number, event);
        self.remark_outcome(None, &outcome);
        self.on_outcome(outcome);
    }

    fn on_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Notice(notice) => self.model.set_notice(&notice),
            Outcome::Asked(number) => {
                // Nobody talks over the user, and the microphone should not hear a reply.
                self.speaker.stop();
                self.talk_since = Some(Instant::now());
                self.publish_listening(number);
            }
            Outcome::Started => self.start_ticking(),
            Outcome::Heard { text, cut } => {
                // Like typing it.
                self.last_key = Some(Instant::now());
                // Whoever checks this process for the question about to be sent must be able to.
                self.undumpable = None;
                let quiet = self.is_quiet();
                // Without the window it is a message of its own.
                let draft = !quiet && !self.model.editor.text().trim().is_empty();
                let review = self.settings.voice.review;
                let why = why_wait([cut, self.card_met_talk(), draft, review]);
                if quiet {
                    self.heard_quietly(&text, why);
                } else {
                    self.model.editor.append(&text);
                    match why {
                        Some(why) => self.model.set_notice(why),
                        None => self.send(),
                    }
                }
            }
        }
        self.show_listening();
    }

    /// Brings the banner and the published state in line with the listener.
    fn show_listening(&mut self) {
        self.model.listen = self.listener.status(Instant::now());
        if !self.listener.is_open() {
            self.published = None;
        }
        if !self.listener.is_active() {
            self.undumpable = None;
        }
        self.settle_hold();
        self.dirty = true;
    }

    /// Asks the supervisor to show that recording `number` listens.
    fn publish_listening(&mut self, number: u64) {
        let sender = self.sender.clone();
        let answer = move |said| {
            let _ = sender.send(Incoming::Spoken(number, Event::Shown(said)));
        };
        match trellis_proto::runtime_paths::default_supervisor_socket_path() {
            Ok(socket) => self.published = Some(Listening::publish(socket, Box::new(answer))),
            Err(err) => answer(Err(format!("Not listening: {err}"))),
        }
    }

    fn start_ticking(&self) {
        let tick = |_, (): &mut (), app: &mut Self| {
            if !app.listener.is_recording() {
                return TimeoutAction::Drop;
            }
            let outcome = app.listener.tick(Instant::now());
            app.remark_outcome(None, &outcome);
            app.on_outcome(outcome);
            TimeoutAction::ToDuration(TICK)
        };
        if let Err(err) = self.handle.insert_source(Timer::from_duration(TICK), tick) {
            tracing::warn!(error = %err.error, "the recording banner will not move");
        }
    }

    /// Unmutes the default microphone, because the user clicked to have it done.
    pub(super) fn unmute(&self) {
        let command = own_command(UNMUTE_COMMAND_ENV).unwrap_or_else(|| {
            [
                system("wpctl").as_str(),
                "set-mute",
                "@DEFAULT_AUDIO_SOURCE@",
                "0",
            ]
            .map(str::to_owned)
            .to_vec()
        });
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let done = command.split_first().is_some_and(|(program, args)| {
                Command::new(program)
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            });
            let _ = sender.send(Incoming::Unmuted(done));
        });
    }

    /// The attempt to unmute is over.
    pub(super) fn on_unmuted(&mut self, done: bool) {
        if done {
            self.cancel_talk();
            self.model
                .set_notice("The microphone is on. Hold Ctrl+Space and speak.");
        } else {
            self.model
                .set_notice("Unmuting did not work; try the microphone key");
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::why_wait;

    #[test]
    fn only_a_whole_message_in_an_empty_box_is_sent() {
        assert_eq!(why_wait([false; 4]), None);
        for (why, says) in [
            ([true, false, false, false], "cut off"),
            ([true; 4], "cut off"),
            ([false, true, false, false], "a command"),
            ([false, true, true, true], "a command"),
            ([false, false, true, false], "Added"),
            ([false, false, true, true], "Added"),
            ([false, false, false, true], "Enter"),
        ] {
            let why = why_wait(why).unwrap_or_default();
            assert!(why.contains(says) && why.contains("Enter sends"), "{why}");
        }
    }
}
