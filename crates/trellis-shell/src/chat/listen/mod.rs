//! Talking to the AI: push to talk, local recognition.
//!
//! [`Listener`] is the whole life of one spoken message: microphone open, recognising, text.
//! It knows nothing about Wayland or the conversation; `super::listening` connects it to the
//! panel. The microphone is open only while a recording runs. The sound stays in memory, goes
//! to a program on this computer, and is dropped; only the text can reach an AI provider.
//!
//! Pressing starts and releasing ends. There is no way to leave it listening: a [`switch`] ends
//! it from the thread that hears the compositor, even if the panel's event loop is stuck, and
//! the clock ends it when nobody watches the key any more. Only releasing lets the text be sent
//! by itself; whatever else ends a recording drops it or leaves it in the message box ([`Cut`]).
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`recorder`] | the microphone |
//! | [`audio`] | loudness, cutting silence, WAV |
//! | [`engine`] | the recognition program |
//! | [`transcript`] | what was really said |
//! | [`banner`] | what the panel shows meanwhile |
//! | [`publish`] | telling the desktop that the microphone is in use, before it is |
//! | [`switch`] | ending it from another thread, and how it ended |
//! | [`program`] | where the programs come from |
//!
//! # Research
//! Discord, Mumble and `TeamSpeak` can keep recording briefly after the key is released, for
//! people who let go on the last syllable. Not here: the key is the promise. Android's and
//! GNOME's microphone indicators stay for as long as the device is open, not as long as the app
//! says it listens; so does this banner.
//!
//! A wake word is left out on purpose: it needs an always-open microphone, a detector such as
//! `openWakeWord` or `rustpotter`, echo cancellation so replies do not wake it, and an indicator
//! the user cannot miss.

pub mod audio;
pub mod banner;
pub mod engine;
pub mod program;
pub mod publish;
pub mod recorder;
pub mod switch;
pub mod transcript;

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::{Engine, Job};
use recorder::{Captured, Limits, Recorder};
use switch::{Cut, Switch};
use transcript::Said;

/// A press shorter than this is a tap by someone who expects to talk after it.
pub const TAP: Duration = Duration::from_millis(300);

/// How long the microphone may send nothing at all before it counts as missing.
const NO_SOUND: Duration = Duration::from_millis(2500);

/// How long it may send nothing but zeros before it counts as muted.
const DEAD_SOUND: Duration = Duration::from_millis(1200);

/// Levels the meter shows.
pub const METER_BARS: usize = 32;

/// What the worker threads report.
#[derive(Debug)]
pub enum Event {
    /// The desktop shows that somebody listens (`Ok`), or does not, or no longer.
    Shown(Result<(), String>),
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
    /// The user wants to talk. Tell the desktop, and pass its answer on as [`Event::Shown`].
    Asked(u64),
    /// The microphone was just opened.
    Started,
    /// The user said this.
    Heard {
        /// The words.
        text: String,
        /// Something else than letting go ended it, so the user should look before it is sent.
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
    /// The key is down, and the desktop is being told. The microphone is still closed.
    Opening {
        since: Instant,
    },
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
    switch: Switch,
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
            switch: Switch::default(),
        }
    }

    /// What ends a message from another thread.
    #[must_use]
    pub fn switch(&self) -> Switch {
        self.switch.clone()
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

    /// Whether the desktop should show that somebody listens.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.state, State::Opening { .. } | State::Recording(_))
    }

    /// Whether a spoken message is under way.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.is_open() || matches!(self.state, State::Recognising { .. })
    }

    /// The key went down: `Super+Ctrl+Space` (`chord`), or something in the panel. A repeat of
    /// a held key changes nothing.
    pub fn press(&mut self, now: Instant, chord: bool) -> Outcome {
        match &self.state {
            State::Opening { .. } => return Outcome::Nothing,
            State::Recording(r) if !r.finishing => return Outcome::Nothing,
            _ => {}
        }
        if self.is_active() {
            return Outcome::Notice("Still working out what you said. Esc cancels.".to_owned());
        }
        if let Err(why) = self.engine.ready() {
            return self.trouble(why, false);
        }
        self.number += 1;
        self.switch.begin(self.number, chord);
        self.state = State::Opening { since: now };
        Outcome::Asked(self.number)
    }

    /// The key went up, after having been down for `held` by the times of its events. Without
    /// that (a compositor older than this panel) the time until `now` counts, which is too long
    /// if the panel was busy.
    pub fn release(&mut self, now: Instant, held: Option<Duration>) -> Outcome {
        let too_short = || Outcome::Notice("Keep it pressed while you speak".to_owned());
        match &mut self.state {
            State::Opening { .. } => {
                self.cancel();
                too_short()
            }
            State::Recording(r) => {
                if std::mem::replace(&mut r.finishing, true) {
                    return Outcome::Nothing;
                }
                if held.unwrap_or_else(|| now.duration_since(r.since)) < TAP {
                    self.cancel();
                    return too_short();
                }
                self.switch.release();
                Outcome::Nothing
            }
            _ => Outcome::Nothing,
        }
    }

    /// Something else than letting go ends the recording: the microphone closes, and what was
    /// said so far waits in the message box.
    pub fn keep(&mut self) {
        match &mut self.state {
            State::Opening { .. } => {
                self.cancel();
            }
            State::Recording(r) if !r.finishing => {
                r.finishing = true;
                self.switch.cut(Cut::Keep);
            }
            _ => {}
        }
    }

    /// Opens the microphone, now that the desktop shows it.
    fn open(&mut self, since: Instant) -> Outcome {
        let (number, tell) = (self.number, Arc::clone(&self.tell));
        let opened = self.switch.open(number, || {
            Recorder::start(&self.record, Limits::default(), move |captured| {
                tell(number, Event::Captured(captured));
            })
        });
        match opened {
            Ok(Some(recorder)) => {
                self.state = State::Recording(Recording {
                    recorder,
                    since,
                    finishing: false,
                    levels: vec![0.0; METER_BARS],
                    any: false,
                    live: false,
                });
                Outcome::Started
            }
            // It ended while the desktop was told; the event loop will hear of it.
            Ok(None) => {
                self.cancel();
                Outcome::Nothing
            }
            Err(why) => self.trouble(why, false),
        }
    }

    fn trouble(&mut self, text: String, muted: bool) -> Outcome {
        self.switch.cut(Cut::Drop);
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
        self.switch.cut(Cut::Drop);
        self.state = State::Idle;
        active
    }

    /// Notices a microphone that sends nothing. Called a few times a second while recording.
    pub fn tick(&mut self, now: Instant) -> Outcome {
        let State::Recording(r) = &self.state else {
            return Outcome::Nothing;
        };
        r.recorder.still_held();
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
        // Another thread may have ended it for good before this event was looked at.
        if self.is_active() && self.switch.cut_of(number) == Some(Cut::Drop) {
            self.cancel();
            return Outcome::Nothing;
        }
        if let Event::Shown(Err(why)) = event {
            // Also after the user let go: what may not be recorded may not be sent.
            return if self.is_active() {
                self.trouble(why, false)
            } else {
                Outcome::Nothing
            };
        }
        match (event, &mut self.state) {
            (Event::Shown(Ok(())), State::Opening { since }) => {
                let since = *since;
                self.open(since)
            }
            (Event::Captured(Captured::Chunk { level, dead }), State::Recording(r)) => {
                r.any = true;
                r.live |= !dead;
                r.levels.push(level);
                let extra = r.levels.len().saturating_sub(METER_BARS);
                r.levels.drain(..extra);
                Outcome::Nothing
            }
            (Event::Captured(Captured::Done { samples, full }), State::Recording(_)) => {
                let cut = full || self.switch.cut_of(number).is_some();
                self.recognise(&samples, cut)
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
            State::Idle | State::Opening { .. } => Status::Idle,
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
    use super::super::control::Heard;
    use super::super::group::Group;
    use super::super::group::tests::ends_soon;
    use super::audio::tests::sound;
    use super::engine::Done;
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};
    use trellis_proto::chat_signal::{ChatAction, ChatSignal};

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
        fn recognise(&self, wav: audio::Sound<u8>, done: Done) -> Result<Job, String> {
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
                "cd '{}' || exit; echo $$ >> pids; cat sound; exec sleep 60",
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

        /// Presses the key, and the desktop agrees.
        fn press(&mut self, ms: u64) -> Outcome {
            let at = self.at(ms);
            match self.listener.press(at, false) {
                Outcome::Asked(number) => self.listener.on_event(number, Event::Shown(Ok(()))),
                other => other,
            }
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
            self.pids().iter().all(|pid| ends_soon(pid))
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
        assert_eq!(rig.press(0), Outcome::Started);
        for ms in [100, 500, 900] {
            assert_eq!(rig.press(ms), Outcome::Nothing, "a repeat");
        }
        rig.step()?;
        let Status::Recording { levels, seconds } = rig.listener.status(rig.at(1000)) else {
            return Err("not recording".into());
        };
        assert!(seconds == 1 && levels.len() == METER_BARS);
        assert!(levels.last().is_some_and(|l| *l > 0.2));
        assert_eq!(rig.listener.release(rig.at(1000), None), Outcome::Nothing);
        assert_eq!(rig.outcome()?, heard("Open Firefox."));
        assert_eq!(rig.listener.status(rig.at(2000)), Status::Idle);
        assert_eq!(rig.pids().len(), 1);
        assert!(rig.microphone_closed());
        assert_eq!(rig.listener.release(rig.at(3000), None), Outcome::Nothing);
        Ok(())
    }

    #[test]
    fn a_tap_stays_one_however_late_the_panel_hears_of_it() -> TestResult {
        for (held, sent) in [(299, false), (300, true)] {
            let label = format!("late-tap-{held}");
            let mut rig = Rig::new(&label, &sound(1500, 6000.0), Some("Hello."))?;
            rig.press(0);
            rig.sound()?;
            let held = Duration::from_millis(held);
            let said = rig.listener.release(rig.at(5_000), Some(held));
            assert_eq!(matches!(said, Outcome::Notice(_)), !sent, "{held:?}");
            assert_eq!(rig.listener.is_active(), sent);
            assert!(rig.microphone_closed());
        }
        // Both events were handled at once after a while: it was still held for long.
        let mut rig = Rig::new("late-both", &sound(1500, 6000.0), Some("Hello."))?;
        rig.press(0);
        rig.sound()?;
        rig.listener
            .release(rig.at(1), Some(Duration::from_secs(1)));
        assert_eq!(rig.outcome()?, heard("Hello."));
        Ok(())
    }

    /// The sound may reach the event loop before the release does.
    #[test]
    fn a_tapped_chord_is_dropped_without_the_event_loop() -> TestResult {
        let mut rig = Rig::new("tapped-chord", &sound(1500, 6000.0), Some("Hello."))?;
        let switch = rig.listener.switch();
        switch.hear(signal(ChatAction::Talk, false));
        let Outcome::Asked(number) = rig.listener.press(rig.at(0), true) else {
            return Err("it asks".into());
        };
        rig.listener.on_event(number, Event::Shown(Ok(())));
        rig.sound()?;
        let mut end = signal(ChatAction::TalkEnd, false);
        end.signal.held_ms = Some(120);
        switch.hear(end);
        assert!(rig.microphone_closed());
        let done = Event::Captured(Captured::Done {
            samples: vec![6_000; 16_000].into(),
            full: false,
        });
        assert_eq!(rig.listener.on_event(number, done), Outcome::Nothing);
        assert!(!rig.listener.is_active(), "not recognised");
        Ok(())
    }

    #[test]
    fn a_tap_closes_the_microphone_and_says_why() -> TestResult {
        let mut rig = Rig::new("tap", &sound(1500, 6000.0), Some("Hello."))?;
        assert_eq!(rig.press(0), Outcome::Started);
        rig.step()?;
        assert!(matches!(
            rig.listener.release(rig.at(150), None),
            Outcome::Notice(_)
        ));
        assert_eq!(rig.listener.status(rig.at(150)), Status::Idle);
        assert!(rig.microphone_closed());
        assert!(rig.engine.wavs.lock().is_ok_and(|w| w.is_empty()));

        assert_eq!(rig.press(1000), Outcome::Started);
        rig.sound()?;
        rig.listener.release(rig.at(2000), None);
        rig.listener.release(rig.at(2010), None);
        assert_eq!(rig.outcome()?, heard("Hello."));
        assert_eq!(rig.pids().len(), 2);
        Ok(())
    }

    #[test]
    fn cancelling_ends_everything_and_late_events_mean_nothing() -> TestResult {
        let mut rig = Rig::new("cancel", &sound(1500, 6000.0), None)?;
        rig.press(0);
        rig.step()?;
        assert!(rig.listener.cancel());
        assert!(!rig.listener.cancel());
        assert!(rig.microphone_closed());
        assert_eq!(rig.listener.release(rig.at(900), None), Outcome::Nothing);
        assert!(!rig.listener.is_active());

        // While recognising, and a new press then.
        rig.press(1000);
        rig.sound()?;
        rig.listener.release(rig.at(2000), None);
        while rig.listener.is_recording() {
            rig.step()?;
        }
        assert_eq!(rig.listener.status(rig.at(2100)), Status::Recognising);
        assert!(matches!(rig.press(2200), Outcome::Notice(_)));
        assert!(rig.listener.cancel());
        let late = Event::Recognised(Ok("Late.".to_owned()));
        assert_eq!(rig.listener.on_event(2, late), Outcome::Nothing);
        rig.press(3000);
        let old = Event::Captured(Captured::Done {
            samples: sound(1000, 6000.0).into(),
            full: false,
        });
        assert_eq!(rig.listener.on_event(2, old), Outcome::Nothing);
        assert!(rig.listener.is_recording(), "an older recording's end");
        Ok(())
    }

    #[test]
    fn silence_and_inventions_are_not_sent() -> TestResult {
        let mut rig = Rig::new("quiet", &vec![3; audio::RATE], Some("Thank you."))?;
        rig.press(0);
        rig.step()?;
        rig.listener.release(rig.at(900), None);
        assert_eq!(rig.outcome()?, nothing_heard());
        assert!(
            rig.engine.wavs.lock().is_ok_and(|w| w.is_empty()),
            "never recognised"
        );

        let mut rig = Rig::new("invent", &sound(1000, 6000.0), Some("Thank you."))?;
        rig.press(0);
        rig.step()?;
        rig.listener.release(rig.at(900), None);
        assert!(matches!(rig.outcome()?, Outcome::Notice(n) if n.contains("Thank you.")));
        Ok(())
    }

    #[test]
    fn a_muted_or_missing_microphone_is_named() -> TestResult {
        let mut rig = Rig::new("muted", &vec![0; audio::RATE], None)?;
        rig.press(0);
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
        rig.press(0);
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
        assert_eq!(rig.press(0), Outcome::Nothing);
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
        rig.press(0);
        let samples = sound(2000, 6000.0).into();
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

    #[test]
    fn the_microphone_waits_until_the_desktop_shows_it() -> TestResult {
        let mut rig = Rig::new("shown", &sound(1500, 6000.0), None)?;
        let asked = rig.listener.press(rig.at(0), false);
        assert_eq!(asked, Outcome::Asked(1));
        assert!(rig.listener.is_open() && !rig.listener.is_recording());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rig.pids(), Vec::<String>::new());
        // Refused.
        let no = || Event::Shown(Err("No bar.".to_owned()));
        rig.listener.on_event(1, no());
        assert!(matches!(
            rig.listener.status(rig.at(1)),
            Status::Trouble { text, .. } if text == "No bar."
        ));
        // Let go before the answer.
        rig.listener.press(rig.at(10), false);
        assert!(matches!(
            rig.listener.release(rig.at(900), None),
            Outcome::Notice(_)
        ));
        rig.listener.on_event(2, Event::Shown(Ok(())));
        assert!(!rig.listener.is_active());
        assert_eq!(rig.pids(), Vec::<String>::new());
        // It can no longer be shown: while recording, and while recognising.
        rig.press(2000);
        rig.sound()?;
        rig.listener.on_event(3, no());
        assert!(!rig.listener.is_active() && rig.microphone_closed());
        rig.press(3000);
        rig.sound()?;
        rig.listener.release(rig.at(4000), None);
        while rig.listener.is_recording() {
            rig.step()?;
        }
        assert!(rig.listener.is_active());
        rig.listener.on_event(4, no());
        let late = Event::Recognised(Ok("Late.".to_owned()));
        assert_eq!(rig.listener.on_event(4, late), Outcome::Nothing);
        Ok(())
    }

    fn signal(action: ChatAction, locked: bool) -> Heard {
        Heard {
            signal: ChatSignal {
                action,
                blackout: Some(false),
                locked: Some(locked),
                held_ms: None,
            },
            sure: true,
        }
    }

    /// Somebody else than the compositor says that the screen is locked. That closes the
    /// microphone and keeps it closed until the compositor knows better or the user closes the
    /// panel; nobody else can take it back.
    #[test]
    fn a_strangers_lock_holds_until_the_compositor_or_the_user_ends_it() -> TestResult {
        let mut rig = Rig::new("claimed", &sound(1500, 6000.0), None)?;
        let switch = rig.listener.switch();
        let claim = |locked| Heard {
            sure: false,
            ..signal(ChatAction::Status, locked)
        };
        assert_eq!(rig.press(0), Outcome::Started);
        rig.sound()?;
        switch.hear(claim(true));
        assert!(rig.microphone_closed());
        rig.listener.cancel();
        switch.hear(claim(false));
        assert!(switch.is_claimed());
        assert_eq!(rig.press(1000), Outcome::Nothing);
        switch.hear(signal(ChatAction::Status, false));
        assert!(!switch.is_claimed());
        assert_eq!(rig.press(2000), Outcome::Started);
        rig.listener.cancel();

        switch.hear(claim(true));
        assert_eq!(rig.press(3000), Outcome::Nothing);
        switch.forgive();
        assert_eq!(rig.press(4000), Outcome::Started);
        rig.listener.cancel();

        // The compositor's own word is not the user's to take back.
        switch.hear(signal(ChatAction::Status, true));
        switch.hear(claim(true));
        assert!(!switch.is_claimed());
        switch.forgive();
        assert_eq!(rig.press(5000), Outcome::Nothing);
        Ok(())
    }

    /// The event loop is stuck: nobody gives the listener an event while the signals arrive.
    #[test]
    fn signals_close_the_microphone_of_a_stuck_panel() -> TestResult {
        for (name, action, locked, kept) in [
            ("lock", ChatAction::Status, true, false),
            ("hide", ChatAction::Hide, false, false),
            ("vt", ChatAction::TalkDrop, false, false),
            ("menu", ChatAction::TalkKeep, false, true),
        ] {
            let mut rig = Rig::new(name, &sound(1500, 6000.0), Some("Half a"))?;
            let switch = rig.listener.switch();
            assert_eq!(rig.press(0), Outcome::Started);
            rig.sound()?;
            switch.hear(signal(action, locked));
            assert!(rig.microphone_closed(), "{name}");
            // It wakes up, and finds the key released, too.
            rig.listener.release(rig.at(1000), None);
            if kept {
                let Outcome::Heard { text, cut } = rig.outcome()? else {
                    return Err("the text is kept".into());
                };
                assert_eq!((text.as_str(), cut), ("Half a", true));
            } else {
                while let Ok((number, event)) = rig.events.recv_timeout(Duration::from_millis(200))
                {
                    assert_eq!(rig.listener.on_event(number, event), Outcome::Nothing);
                }
                assert!(rig.engine.wavs.lock().is_ok_and(|w| w.is_empty()), "{name}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_lock_during_recognition_drops_the_text() -> TestResult {
        let mut rig = Rig::new("late-lock", &sound(1500, 6000.0), None)?;
        rig.press(0);
        rig.sound()?;
        rig.listener.release(rig.at(1000), None);
        while rig.listener.is_recording() {
            rig.step()?;
        }
        let switch = rig.listener.switch();
        // The menu changes nothing: the user had let go.
        switch.hear(signal(ChatAction::TalkKeep, false));
        assert_eq!(switch.cut_of(1), None);
        switch.hear(signal(ChatAction::Status, true));
        let text = Event::Recognised(Ok("Secret.".to_owned()));
        assert_eq!(rig.listener.on_event(1, text), Outcome::Nothing);
        assert!(!rig.listener.is_active());
        // While locked nothing starts, whatever the event loop believes.
        rig.press(2000);
        assert!(!rig.listener.is_active());
        assert_eq!(rig.pids().len(), 1);
        Ok(())
    }

    #[test]
    fn a_chord_that_is_over_by_then_opens_nothing() -> TestResult {
        let mut rig = Rig::new("chord", &sound(1500, 6000.0), Some("Yes."))?;
        let switch = rig.listener.switch();
        let start = |rig: &mut Rig, ms| {
            let Outcome::Asked(number) = rig.listener.press(rig.at(ms), true) else {
                return Outcome::Nothing;
            };
            rig.listener.on_event(number, Event::Shown(Ok(())))
        };
        switch.hear(signal(ChatAction::Talk, false));
        switch.hear(signal(ChatAction::TalkEnd, false));
        assert_eq!(start(&mut rig, 0), Outcome::Nothing);
        assert_eq!(rig.pids(), Vec::<String>::new());

        switch.hear(signal(ChatAction::Talk, false));
        assert_eq!(start(&mut rig, 1000), Outcome::Started);
        rig.sound()?;
        switch.hear(signal(ChatAction::TalkEnd, false));
        assert!(rig.microphone_closed(), "without the event loop");
        rig.listener.release(rig.at(2000), None);
        assert_eq!(rig.outcome()?, heard("Yes."), "an end the user meant");
        Ok(())
    }

    #[test]
    fn what_is_kept_waits_for_the_user() -> TestResult {
        let mut rig = Rig::new("keep", &sound(1500, 6000.0), Some("Half a"))?;
        rig.press(0);
        rig.sound()?;
        rig.listener.keep();
        // The release that comes with it is no "send it".
        rig.listener.release(rig.at(1000), None);
        assert!(matches!(rig.outcome()?, Outcome::Heard { cut: true, .. }));
        assert!(rig.microphone_closed());
        Ok(())
    }
}
