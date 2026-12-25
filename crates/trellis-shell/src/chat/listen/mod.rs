//! Talking to the AI: push to talk, local recognition.
//!
//! [`Listener`] is the whole life of one spoken message: microphone open, recognising, text.
//! It knows nothing about Wayland or the conversation; `super::listening` connects it to the
//! panel. The microphone is open only while a recording runs. The sound stays in memory, goes
//! to a program on this computer, and is dropped; only the text can reach an AI provider.
//!
//! Pressing starts and releasing ends. There is no way to leave it listening.
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`recorder`] | the microphone |
//! | [`audio`] | loudness, cutting silence, WAV |
//! | [`engine`] | the recognition program |
//! | [`transcript`] | what was really said |
//! | [`banner`] | what the panel shows meanwhile |
//! | [`publish`] | telling the desktop that the microphone is in use |
//!
//! # Research
//! Discord, Mumble and `TeamSpeak` can keep recording briefly after the key is released, for
//! people who let go on the last syllable. Not here: the key is the promise. Android's and GNOME's microphone indicators stay for as long as the device is
//! open, not as long as the app says it listens; so does this banner.
//!
//! A wake word is left out on purpose: it needs an always-open microphone, a detector such as
//! `openWakeWord` or `rustpotter`, echo cancellation so replies do not wake it, and an indicator
//! the user cannot miss.

pub mod audio;
pub mod banner;
pub mod engine;
pub mod publish;
pub mod recorder;
pub mod transcript;

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::{Engine, Job};
use recorder::{Captured, MAX_SECONDS, Recorder};
use transcript::Said;

/// A press shorter than this is a tap by someone who expects to talk after it.
const TAP: Duration = Duration::from_millis(300);

/// How long the microphone may send nothing at all before it counts as missing.
const NO_SOUND: Duration = Duration::from_millis(2500);

/// How long it may send nothing but zeros before it counts as muted.
const DEAD_SOUND: Duration = Duration::from_millis(1200);

/// Levels the meter shows.
pub const METER_BARS: usize = 32;

/// What the worker threads report.
#[derive(Debug)]
pub enum Event {
    /// From the microphone.
    Captured(Captured),
    /// From the recogniser.
    Recognised(Result<String, String>),
}

/// Takes events with the number of the recording they belong to. Called from other threads.
pub type Tell = Arc<dyn Fn(u64, Event) + Send + Sync>;

/// What the panel has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing but redrawing.
    Nothing,
    /// The microphone was just opened.
    Started,
    /// The user said this.
    Heard {
        /// The words.
        text: String,
        /// The time limit cut it off, so the user should look before it is sent.
        cut: bool,
    },
    /// A short remark.
    Notice(String),
}

/// What the panel shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    /// Nothing.
    #[default]
    Idle,
    /// The microphone is open.
    Recording {
        /// For how long.
        seconds: u64,
        /// Newest loudness last, 0 to 1.
        levels: Vec<f32>,
    },
    /// The microphone is closed; the text is on its way.
    Recognising,
    /// It did not work.
    Trouble {
        /// Why, and what to do.
        text: String,
        /// The microphone is muted, which the panel can change.
        muted: bool,
    },
}

/// The recording under way.
#[derive(Debug)]
struct Recording {
    recorder: Recorder,
    since: Instant,
    /// The key is up; the last samples are on their way.
    finishing: bool,
    levels: Vec<f32>,
    /// Something came from the microphone.
    any: bool,
    /// Something other than zeros did.
    live: bool,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    Recording(Recording),
    Recognising {
        _job: Job,
        cut: bool,
    },
    Trouble {
        text: String,
        muted: bool,
    },
}

/// One spoken message at a time.
pub struct Listener {
    record: Vec<String>,
    engine: Arc<dyn Engine>,
    tell: Tell,
    /// Number of the newest recording; events of older ones are ignored.
    number: u64,
    state: State,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener")
            .field("record", &self.record)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl Listener {
    /// A listener that records with the command `record`.
    #[must_use]
    pub fn new(record: Vec<String>, engine: Arc<dyn Engine>, tell: Tell) -> Self {
        Self {
            record,
            engine,
            tell,
            number: 0,
            state: State::Idle,
        }
    }

    /// Uses `engine` from the next recording on.
    pub fn set_engine(&mut self, engine: Arc<dyn Engine>) {
        self.engine = engine;
    }

    /// Whether the microphone is open.
    #[must_use]
    pub const fn is_recording(&self) -> bool {
        matches!(self.state, State::Recording(_))
    }

    /// Whether a spoken message is under way.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self.state, State::Recording(_) | State::Recognising { .. })
    }

    /// The key went down. A repeat of a held key changes nothing.
    pub fn press(&mut self, now: Instant) -> Outcome {
        match &self.state {
            State::Recording(r) if !r.finishing => Outcome::Nothing,
            _ => self.start(now),
        }
    }

    /// The key went up.
    pub fn release(&mut self, now: Instant) -> Outcome {
        let State::Recording(r) = &mut self.state else {
            return Outcome::Nothing;
        };
        if std::mem::replace(&mut r.finishing, true) {
            return Outcome::Nothing;
        }
        if now.duration_since(r.since) < TAP {
            self.state = State::Idle;
            return Outcome::Notice("Keep it pressed while you speak".to_owned());
        }
        r.recorder.finish();
        Outcome::Nothing
    }

    fn start(&mut self, now: Instant) -> Outcome {
        if self.is_active() {
            return Outcome::Notice("Still working out what you said. Esc cancels.".to_owned());
        }
        if let Err(why) = self.engine.ready() {
            return self.trouble(why, false);
        }
        self.number += 1;
        let (number, tell) = (self.number, Arc::clone(&self.tell));
        let limit = MAX_SECONDS * audio::RATE;
        match Recorder::start(&self.record, limit, move |captured| {
            tell(number, Event::Captured(captured));
        }) {
            Ok(recorder) => {
                self.state = State::Recording(Recording {
                    recorder,
                    since: now,
                    finishing: false,
                    levels: vec![0.0; METER_BARS],
                    any: false,
                    live: false,
                });
                Outcome::Started
            }
            Err(why) => self.trouble(why, false),
        }
    }

    fn trouble(&mut self, text: String, muted: bool) -> Outcome {
        self.state = State::Trouble { text, muted };
        Outcome::Nothing
    }

    fn missing(&mut self) -> Outcome {
        self.trouble(
            "No sound from a microphone. Is one connected, and chosen as the input device?"
                .to_owned(),
            false,
        )
    }

    fn muted(&mut self) -> Outcome {
        self.trouble("The microphone is muted.".to_owned(), true)
    }

    /// Drops the recording or recognition under way, with its sound, and any trouble shown.
    /// Returns whether a spoken message was under way.
    pub fn cancel(&mut self) -> bool {
        let active = self.is_active();
        self.state = State::Idle;
        active
    }

    /// Notices a microphone that sends nothing. Called a few times a second while recording.
    pub fn tick(&mut self, now: Instant) -> Outcome {
        let State::Recording(r) = &self.state else {
            return Outcome::Nothing;
        };
        let open = now.duration_since(r.since);
        if !r.any && open >= NO_SOUND {
            return self.missing();
        }
        if r.any && !r.live && open >= DEAD_SOUND {
            return self.muted();
        }
        Outcome::Nothing
    }

    /// Takes an event of recording `number`.
    pub fn on_event(&mut self, number: u64, event: Event) -> Outcome {
        if number != self.number {
            return Outcome::Nothing;
        }
        match (event, &mut self.state) {
            (Event::Captured(Captured::Chunk { level, dead }), State::Recording(r)) => {
                r.any = true;
                r.live |= !dead;
                r.levels.push(level);
                let extra = r.levels.len().saturating_sub(METER_BARS);
                r.levels.drain(..extra);
                Outcome::Nothing
            }
            (Event::Captured(Captured::Done { samples, full }), State::Recording(_)) => {
                self.recognise(&samples, full)
            }
            (Event::Recognised(result), State::Recognising { cut, .. }) => {
                let cut = *cut;
                self.state = State::Idle;
                match result.map(|text| transcript::read(&text)) {
                    Ok(Said::Words(text)) => Outcome::Heard { text, cut },
                    Ok(Said::Nothing) => nothing_heard(),
                    Ok(Said::Invented(text)) => Outcome::Notice(format!(
                        "Not sent: \u{201c}{text}\u{201d} is what silence often looks like."
                    )),
                    Err(why) => self.trouble(why, false),
                }
            }
            _ => Outcome::Nothing,
        }
    }

    fn recognise(&mut self, samples: &[i16], cut: bool) -> Outcome {
        // The microphone is closed now, whatever follows.
        self.state = State::Idle;
        if samples.is_empty() {
            return self.missing();
        }
        // The first moments of a stream may be zeros on a working microphone, too.
        if audio::is_dead(samples) && samples.len() >= audio::RATE / 2 {
            return self.muted();
        }
        let Some(speech) = audio::speech(samples) else {
            return nothing_heard();
        };
        let (number, tell) = (self.number, Arc::clone(&self.tell));
        let done = Box::new(move |result| tell(number, Event::Recognised(result)));
        match self.engine.recognise(audio::wav(speech), done) {
            Ok(job) => {
                self.state = State::Recognising { _job: job, cut };
                Outcome::Nothing
            }
            Err(why) => self.trouble(why, false),
        }
    }

    /// What to show at `now`.
    #[must_use]
    pub fn status(&self, now: Instant) -> Status {
        match &self.state {
            State::Idle => Status::Idle,
            State::Recording(r) => Status::Recording {
                seconds: now.duration_since(r.since).as_secs(),
                levels: r.levels.clone(),
            },
            State::Recognising { .. } => Status::Recognising,
            State::Trouble { text, muted } => Status::Trouble {
                text: text.clone(),
                muted: *muted,
            },
        }
    }
}

fn nothing_heard() -> Outcome {
    Outcome::Notice("Nothing heard.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::group::Group;
    use super::super::group::tests::{eventually, running};
    use super::audio::tests::sound;
    use super::engine::Done;
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const WAIT: Duration = Duration::from_secs(10);

    /// An engine that answers at once, or never.
    struct Fake {
        ready: Result<(), String>,
        answer: Option<Result<String, String>>,
        wavs: Mutex<Vec<usize>>,
    }

    impl Engine for Fake {
        fn ready(&self) -> Result<(), String> {
            self.ready.clone()
        }
        fn recognise(&self, wav: Vec<u8>, done: Done) -> Result<Job, String> {
            if let Ok(mut wavs) = self.wavs.lock() {
                wavs.push(wav.len());
            }
            let (group, mut child) =
                Group::spawn(Command::new("/bin/sleep").arg("60")).map_err(|e| e.to_string())?;
            let waiting = group.clone();
            std::thread::spawn(move || waiting.wait(&mut child));
            if let Some(answer) = self.answer.clone() {
                std::thread::spawn(move || done(answer));
            }
            Ok(Job::new(group))
        }
    }

    struct Rig {
        listener: Listener,
        engine: Arc<Fake>,
        events: Receiver<(u64, Event)>,
        dir: PathBuf,
        start: Instant,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        /// The recorder plays `samples` and then keeps the "microphone" open.
        fn new(name: &str, samples: &[i16], answer: Option<&str>) -> std::io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-listen-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            std::fs::write(dir.join("sound"), bytes)?;
            let script = format!(
                "cd '{}'; echo $$ >> pids; cat sound; exec sleep 60",
                dir.display()
            );
            let engine = Arc::new(Fake {
                ready: Ok(()),
                answer: answer.map(|a| Ok(a.to_owned())),
                wavs: Mutex::default(),
            });
            let (tx, events) = channel();
            let tx = Mutex::new(tx);
            let tell: Tell = Arc::new(move |number, event| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send((number, event));
                }
            });
            Ok(Self {
                listener: Listener::new(
                    ["/bin/sh".to_owned(), "-c".to_owned(), script].to_vec(),
                    Arc::clone(&engine) as Arc<dyn Engine>,
                    tell,
                ),
                engine,
                events,
                dir,
                start: Instant::now(),
            })
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        /// Passes one event on.
        fn step(&mut self) -> Result<Outcome, Box<dyn std::error::Error>> {
            let (number, event) = self.events.recv_timeout(WAIT)?;
            Ok(self.listener.on_event(number, event))
        }

        /// Passes events on until the newest recording has sound; an older one may have left some.
        fn sound(&mut self) -> TestResult {
            loop {
                let (number, event) = self.events.recv_timeout(WAIT)?;
                self.listener.on_event(number, event);
                if number == self.listener.number {
                    return Ok(());
                }
            }
        }

        /// Passes events on until one has an outcome.
        fn outcome(&mut self) -> Result<Outcome, Box<dyn std::error::Error>> {
            loop {
                let outcome = self.step()?;
                if outcome != Outcome::Nothing || !self.listener.is_active() {
                    return Ok(outcome);
                }
            }
        }

        fn pids(&self) -> Vec<String> {
            let text = std::fs::read_to_string(self.dir.join("pids")).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }

        fn microphone_closed(&self) -> bool {
            eventually(|| self.pids().iter().all(|pid| !running(pid)))
        }
    }

    fn heard(text: &str) -> Outcome {
        Outcome::Heard {
            text: text.to_owned(),
            cut: false,
        }
    }

    #[test]
    fn hold_speak_release() -> TestResult {
        let mut rig = Rig::new("hold", &sound(1500, 6000.0), Some(" Open Firefox.\n"))?;
        assert_eq!(rig.listener.press(rig.at(0)), Outcome::Started);
        for ms in [100, 500, 900] {
            assert_eq!(rig.listener.press(rig.at(ms)), Outcome::Nothing, "a repeat");
        }
        rig.step()?;
        let Status::Recording { levels, seconds } = rig.listener.status(rig.at(1000)) else {
            return Err("not recording".into());
        };
        assert!(seconds == 1 && levels.len() == METER_BARS);
        assert!(levels.last().is_some_and(|l| *l > 0.2));
        assert_eq!(rig.listener.release(rig.at(1000)), Outcome::Nothing);
        assert_eq!(rig.outcome()?, heard("Open Firefox."));
        assert_eq!(rig.listener.status(rig.at(2000)), Status::Idle);
        assert_eq!(rig.pids().len(), 1);
        assert!(rig.microphone_closed());
        assert_eq!(rig.listener.release(rig.at(3000)), Outcome::Nothing);
        Ok(())
    }

    #[test]
    fn a_tap_closes_the_microphone_and_says_why() -> TestResult {
        let mut rig = Rig::new("tap", &sound(1500, 6000.0), Some("Hello."))?;
        assert_eq!(rig.listener.press(rig.at(0)), Outcome::Started);
        rig.step()?;
        assert!(matches!(
            rig.listener.release(rig.at(150)),
            Outcome::Notice(_)
        ));
        assert_eq!(rig.listener.status(rig.at(150)), Status::Idle);
        assert!(rig.microphone_closed());
        assert!(rig.engine.wavs.lock().is_ok_and(|w| w.is_empty()));

        assert_eq!(rig.listener.press(rig.at(1000)), Outcome::Started);
        rig.sound()?;
        rig.listener.release(rig.at(2000));
        rig.listener.release(rig.at(2010));
        assert_eq!(rig.outcome()?, heard("Hello."));
        assert_eq!(rig.pids().len(), 2);
        Ok(())
    }

    #[test]
    fn cancelling_ends_everything_and_late_events_mean_nothing() -> TestResult {
        let mut rig = Rig::new("cancel", &sound(1500, 6000.0), None)?;
        rig.listener.press(rig.at(0));
        rig.step()?;
        assert!(rig.listener.cancel());
        assert!(!rig.listener.cancel());
        assert!(rig.microphone_closed());
        assert_eq!(rig.listener.release(rig.at(900)), Outcome::Nothing);
        assert!(!rig.listener.is_active());

        // While recognising, and a new press then.
        rig.listener.press(rig.at(1000));
        rig.sound()?;
        rig.listener.release(rig.at(2000));
        while rig.listener.is_recording() {
            rig.step()?;
        }
        assert_eq!(rig.listener.status(rig.at(2100)), Status::Recognising);
        assert!(matches!(
            rig.listener.press(rig.at(2200)),
            Outcome::Notice(_)
        ));
        assert!(rig.listener.cancel());
        let late = Event::Recognised(Ok("Late.".to_owned()));
        assert_eq!(rig.listener.on_event(2, late), Outcome::Nothing);
        rig.listener.press(rig.at(3000));
        let old = Event::Captured(Captured::Done {
            samples: sound(1000, 6000.0),
            full: false,
        });
        assert_eq!(rig.listener.on_event(2, old), Outcome::Nothing);
        assert!(rig.listener.is_recording(), "an older recording's end");
        Ok(())
    }

    #[test]
    fn silence_and_inventions_are_not_sent() -> TestResult {
        let mut rig = Rig::new("quiet", &vec![3; audio::RATE], Some("Thank you."))?;
        rig.listener.press(rig.at(0));
        rig.step()?;
        rig.listener.release(rig.at(900));
        assert_eq!(rig.outcome()?, nothing_heard());
        assert!(
            rig.engine.wavs.lock().is_ok_and(|w| w.is_empty()),
            "never recognised"
        );

        let mut rig = Rig::new("invent", &sound(1000, 6000.0), Some("Thank you."))?;
        rig.listener.press(rig.at(0));
        rig.step()?;
        rig.listener.release(rig.at(900));
        assert!(matches!(rig.outcome()?, Outcome::Notice(n) if n.contains("Thank you.")));
        Ok(())
    }

    #[test]
    fn a_muted_or_missing_microphone_is_named() -> TestResult {
        let mut rig = Rig::new("muted", &vec![0; audio::RATE], None)?;
        rig.listener.press(rig.at(0));
        rig.step()?;
        rig.listener.tick(rig.at(1100));
        assert!(rig.listener.is_recording(), "give it a moment");
        rig.listener.tick(rig.at(1300));
        assert!(matches!(
            rig.listener.status(rig.at(1300)),
            Status::Trouble { muted: true, .. }
        ));
        assert!(rig.microphone_closed());

        let mut rig = Rig::new("none", &[], None)?;
        rig.listener.press(rig.at(0));
        rig.listener.tick(rig.at(2400));
        assert!(rig.listener.is_recording());
        rig.listener.tick(rig.at(2600));
        assert!(matches!(
            rig.listener.status(rig.at(2600)),
            Status::Trouble { muted: false, text } if text.contains("microphone")
        ));
        assert!(!rig.listener.cancel(), "nothing was under way");
        assert_eq!(rig.listener.status(rig.at(2700)), Status::Idle);
        Ok(())
    }

    #[test]
    fn a_missing_engine_is_named_without_opening_the_microphone() -> TestResult {
        let mut rig = Rig::new("engine", &[], None)?;
        rig.listener.set_engine(Arc::new(Fake {
            ready: Err("Install it.".to_owned()),
            answer: None,
            wavs: Mutex::default(),
        }));
        assert_eq!(rig.listener.press(rig.at(0)), Outcome::Nothing);
        assert!(matches!(
            rig.listener.status(rig.at(0)),
            Status::Trouble { text, muted: false } if text == "Install it."
        ));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rig.pids().len(), 0);
        Ok(())
    }

    #[test]
    fn what_the_limit_cut_off_is_marked() -> TestResult {
        let mut rig = Rig::new("cut", &sound(1000, 6000.0), Some("And so on"))?;
        rig.listener.press(rig.at(0));
        let samples = sound(2000, 6000.0);
        rig.listener.on_event(
            1,
            Event::Captured(Captured::Done {
                samples,
                full: true,
            }),
        );
        assert_eq!(
            rig.outcome()?,
            Outcome::Heard {
                text: "And so on".to_owned(),
                cut: true
            }
        );
        Ok(())
    }
}
