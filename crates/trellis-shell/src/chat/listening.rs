//! Talking to the AI, connected to the panel: keys, the button, signals, and what happens with
//! the text. The recording itself is [`super::listen`]'s.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};

use super::app::{App, Incoming};
use super::listen::engine::Program;
use super::listen::publish::Listening;
use super::listen::recorder::default_command;
use super::listen::{Event, Listener, Outcome};

/// Overrides the program that records (tests, development); it gets no arguments.
const RECORD_COMMAND_ENV: &str = "TRELLIS_RECORD_CMD";

/// Overrides the program that unmutes the microphone (tests, development).
const UNMUTE_COMMAND_ENV: &str = "TRELLIS_UNMUTE_CMD";

/// How often the banner is refreshed while the microphone is open.
const TICK: Duration = Duration::from_millis(100);

/// What the user did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Talk {
    /// Pressed the key, the chord or the button.
    Press,
    /// Let go of it.
    Release,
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

/// The program the variable `env` names, if any.
fn own_command(env: &str) -> Option<Vec<String>> {
    let program = std::env::var(env).ok().filter(|p| !p.is_empty())?;
    Some(vec![program])
}

impl App {
    /// Takes `[ai.voice]` as it is now.
    pub(super) fn configure_listening(&mut self) {
        let home = std::env::var_os("HOME");
        let engine = Program::from_config(&self.voice_config, home.as_deref().map(Path::new));
        self.listener.set_engine(Arc::new(engine));
        self.model.can_listen = self.voice_config.listen;
    }

    /// Starts or ends a spoken message.
    pub(super) fn talk(&mut self, talk: Talk) {
        let now = Instant::now();
        if talk == Talk::Press {
            if self.model.blackout() || self.panel.is_none() {
                return;
            }
            self.model.clear_notice();
            if !self.voice_config.listen {
                self.model
                    .set_notice("Listening is turned off ([ai.voice] listen)");
                self.dirty = true;
                return;
            }
        }
        let outcome = match talk {
            Talk::Press => self.listener.press(now),
            Talk::Release => self.listener.release(now),
        };
        self.on_outcome(outcome);
    }

    /// Drops a spoken message under way, with its sound. Returns whether there was one.
    pub(super) fn cancel_talk(&mut self) -> bool {
        let active = self.listener.cancel();
        self.show_listening();
        active
    }

    /// Something came from the microphone or the recogniser.
    pub(super) fn on_spoken(&mut self, number: u64, event: Event) {
        let outcome = self.listener.on_event(number, event);
        self.on_outcome(outcome);
    }

    /// The supervisor says that Privacy Blackout is on or the session locked.
    pub(super) fn on_listening_refused(&mut self) {
        if self.listener.is_recording() {
            self.cancel_talk();
            self.model
                .set_notice("Not listening: Privacy Blackout is on, or the session is locked");
        }
    }

    fn on_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Notice(notice) => self.model.set_notice(&notice),
            Outcome::Started => {
                // Nobody talks over the user, and the microphone should not hear a reply.
                self.speaker.stop();
                self.publish_listening();
                self.start_ticking();
            }
            Outcome::Heard { text, cut } => {
                self.model.editor.append(&text);
                if cut {
                    self.model
                        .set_notice("That was a minute, the longest. Enter sends it.");
                } else if self.voice_config.review {
                    self.model.set_notice("Enter sends it");
                } else {
                    self.send();
                }
            }
        }
        self.show_listening();
    }

    /// Brings the banner and the published state in line with the listener.
    fn show_listening(&mut self) {
        self.model.listen = self.listener.status(Instant::now());
        if !self.listener.is_recording() {
            self.published = None;
        }
        self.dirty = true;
    }

    fn publish_listening(&mut self) {
        if let Ok(socket) = trellis_proto::runtime_paths::default_supervisor_socket_path() {
            let sender = self.sender.clone();
            self.published = Some(Listening::publish(socket, move || {
                let _ = sender.send(Incoming::ListeningRefused);
            }));
        }
    }

    fn start_ticking(&self) {
        let tick = |_, (): &mut (), app: &mut Self| {
            if !app.listener.is_recording() {
                return TimeoutAction::Drop;
            }
            let outcome = app.listener.tick(Instant::now());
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
            ["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "0"]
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
