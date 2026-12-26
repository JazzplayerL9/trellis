//! From requests to sound: the queue, the model's thread and the stop.
//!
//! A stop has to win against everything under way. Each one starts a new *round*; what the
//! model finishes for an earlier round is thrown away. (A piece being made cannot be
//! interrupted, but pieces are short, and nobody hears it.)

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cadenzia::text::chunk_text;
use cadenzia::{CadenziaError, Dialect, PauseKind, TtsEngine, VoiceParams};

use trellis_proto::speech::{SpeechEvent, SpeechRequest};

use crate::effect::Effect;
use crate::pieces::{Pace, ends_with_pause, first_piece, spoken_chars};
use crate::player::{LEAD, Output};
use crate::profile::{Accent, Profile, narrow};
use crate::quiet::{edges, trim};
use crate::settings::Watched;

/// What a user reads whose computer does not have the model.
pub const MODEL_MISSING: &str = "The voice needs its files first (120 MB, once). Open \
trellis-settings and press \"Get the voice\", or run: trellis-voice-setup --speak";

/// How long the process stays, with the model in memory, after the last request.
pub const IDLE_EXIT: Duration = Duration::from_mins(5);

/// Most texts waiting to be spoken.
pub const MAX_WAITING: usize = 200;

/// A sentence of an announcement longer than this is cut at its commas: the model takes no more
/// than about this at a time.
const LONG_SENTENCE: usize = 220;

/// Silence kept on either side of a join inside a sentence, in parts of a second (5 ms).
const JOIN_MARGIN: u32 = 200;

/// What [`Requests::run`] tells about its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A piece was handed over to be played.
    Piece(Piece),
    /// A piece could not be spoken; a sentence for the user.
    Failed(String),
    /// Everything asked for has been heard.
    Silent,
}

/// A piece of speech, and how it follows the one before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// What was said.
    pub text: String,
    /// Whether it goes on with a sentence.
    pub inside: bool,
    /// How long the model took.
    pub made: Duration,
    /// How long it sounds, silence at its edges included.
    pub length: Duration,
    /// Silence between the end of the piece before and the start of this one.
    pub silence: Duration,
    /// Silence put before it, so that what follows it is ready in time.
    pub wait: Duration,
    /// Silence on top of that because this piece was not ready in time.
    pub dry: Duration,
}

/// Makes audio from text.
pub trait Voice: Send {
    /// Samples per second.
    fn sample_rate(&self) -> u32;
    /// `text` as it should be given to [`Self::speak`], in pieces: with its pronunciations.
    fn prepare(&self, text: &str) -> String;
    /// `text` as mono samples; empty if nothing in it can be spoken.
    ///
    /// # Errors
    /// A sentence for the user.
    fn speak(&self, text: &str) -> Result<Vec<f32>, String>;
    /// How long to pause for `kind`.
    fn pause(&self, kind: PauseKind) -> Duration;
    /// Sounds like `profile` from now on, or like the user's chosen voice.
    fn wear(&self, profile: Option<&Profile>);
}

/// The cadenzia voice.
#[derive(Debug)]
pub struct Cadenzia {
    engine: TtsEngine,
    now: Mutex<Now>,
}

/// What it sounds like at the moment.
#[derive(Debug)]
struct Now {
    watched: Watched,
    /// A voice being tried out, instead of the chosen one.
    trial: Option<Profile>,
    /// The profile spoken with last, and its effect, which remembers the note of the voice.
    worn: Option<Profile>,
    effect: Effect,
}

impl Now {
    /// The profile to speak with. Another one than before starts with a fresh effect.
    fn profile(&mut self) -> Profile {
        let profile = self
            .trial
            .clone()
            .unwrap_or_else(|| self.watched.current().profile.clone());
        if self.worn.as_ref() != Some(&profile) {
            self.effect = Effect::default();
            self.worn = Some(profile.clone());
        }
        profile
    }
}

/// `profile` as the model takes it.
fn params(profile: &Profile) -> VoiceParams {
    let mixed = profile.mix.iter();
    VoiceParams {
        blends: mixed.map(|m| (m.voice.clone(), narrow(m.amount))).collect(),
        target_rms_db: Some(narrow(profile.loudness)),
        dialect: match profile.accent {
            Accent::Own => None,
            Accent::American => Some(Dialect::EnUs),
            Accent::British => Some(Dialect::EnGb),
        },
        ..VoiceParams::new(profile.voice.clone())
            .speed(narrow(profile.speed))
            .pause_scale(narrow(profile.pauses))
    }
}

impl Cadenzia {
    /// Loads the model and says a word to nobody, so the first real sentence is not slowed by
    /// the model's own first-time work.
    ///
    /// # Errors
    /// A sentence saying what is missing.
    pub fn load(mut watched: Watched) -> Result<Self, String> {
        let settings = watched.current().clone();
        let found = cadenzia::discover_assets();
        let or_found = |named: Option<PathBuf>,
                        pick: fn(&cadenzia::DiscoveredAssets) -> &PathBuf| {
            // Named but gone: the usual place may have it, where the download puts it.
            named
                .filter(|file| file.is_file())
                .or_else(|| found.as_ref().map(|f| pick(f).clone()))
        };
        let model = or_found(settings.model, |f| &f.model_path);
        let voices = or_found(settings.voices, |f| &f.voices_path);
        let (Some(model), Some(voices)) = (model, voices) else {
            return Err(MODEL_MISSING.to_owned());
        };
        let engine = TtsEngine::builder()
            .threads(settings.threads)
            .model_path(model)
            .voices_path(voices)
            .build()
            .map_err(|e| format!("The voice cannot be loaded: {e}"))?;
        let voice = Self {
            engine,
            now: Mutex::new(Now {
                watched,
                trial: None,
                worn: None,
                effect: Effect::default(),
            }),
        };
        voice.speak("Ready when you are.")?;
        Ok(voice)
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Voice for Cadenzia {
    fn sample_rate(&self) -> u32 {
        self.engine.sample_rate()
    }

    fn prepare(&self, text: &str) -> String {
        let text = crate::units::spell_out(text);
        self.now().watched.current().lexicon.apply(&text)
    }

    fn speak(&self, text: &str) -> Result<Vec<f32>, String> {
        if !text.contains(char::is_alphanumeric) {
            return Ok(Vec::new());
        }
        let profile = self.now().profile();
        let mut made = self.engine.synthesize(text, &params(&profile));
        if let Err(CadenziaError::VoiceNotFound { .. } | CadenziaError::InvalidParameter { .. }) =
            made
        {
            // A mistake in say.conf, or a file without that voice: rather another than none.
            made = self.engine.synthesize(text, &VoiceParams::default());
        }
        match made {
            Ok(mut audio) => {
                let rate = usize::try_from(audio.sample_rate).unwrap_or(0);
                let mut now = self.now();
                // The same voice as before the model went to work, unless it was changed since.
                now.effect.apply(&mut audio.samples, rate, profile.effect());
                drop(now);
                Ok(audio.samples)
            }
            Err(CadenziaError::EmptyInput) => Ok(Vec::new()),
            Err(e) => Err(format!("The voice failed: {e}")),
        }
    }

    fn pause(&self, kind: PauseKind) -> Duration {
        let ms = kind.effective_millis(narrow(self.now().profile().pauses));
        Duration::from_secs_f32((ms / 1000.0).clamp(0.0, 5.0))
    }

    fn wear(&self, profile: Option<&Profile>) {
        self.now().trial = profile.cloned();
    }
}

/// Takes what is to be told about a sample to whoever asked for it.
pub type Answer = Arc<dyn Fn(&SpeechEvent) + Send + Sync>;

/// A voice being tried out.
#[derive(Clone)]
struct Trial {
    id: u32,
    profile: Profile,
    answer: Answer,
}

impl Trial {
    fn ended(&self) {
        (self.answer)(&SpeechEvent::SampleEnded { id: self.id });
    }
}

impl std::fmt::Debug for Trial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trial")
            .field("id", &self.id)
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

/// A text to speak.
#[derive(Debug)]
struct Asked {
    text: String,
    announcement: bool,
    trial: Option<Trial>,
}

/// What the model made of a piece, ready to be played.
#[derive(Debug)]
struct Made {
    piece: Piece,
    samples: Vec<f32>,
    pause: Duration,
}

#[derive(Debug, Default)]
struct Queue {
    texts: VecDeque<Asked>,
    round: u64,
    closed: bool,
    output: Option<Arc<Output>>,
    /// The sample being made or heard, and its round.
    sample: Option<(Trial, u64)>,
}

impl Queue {
    /// Falls silent now and forgets the rest.
    fn stop(&mut self) {
        for asked in self.texts.drain(..) {
            if let Some(trial) = asked.trial {
                trial.ended();
            }
        }
        self.round += 1;
        // Under the lock, so the model's thread cannot add to an output just silenced.
        if let Some(output) = &self.output {
            output.silence();
        }
    }
}

/// The requests waiting to be spoken; shared by the reading and the model's thread.
#[derive(Debug, Default)]
pub struct Requests {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Requests {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Speaks `text` after what was asked for before; as an `announcement`, without cutting its
    /// sentences. With [`MAX_WAITING`] texts waiting it is
    /// dropped: whoever sends that much is not being listened to.
    pub fn say(&self, text: String, announcement: bool) {
        let mut queue = self.lock();
        if queue.texts.len() < MAX_WAITING {
            queue.texts.push_back(Asked {
                text,
                announcement,
                trial: None,
            });
        }
        drop(queue);
        self.changed.notify_all();
    }

    /// Does what `request` asks. `answer` hears how a sample goes.
    pub fn take(&self, request: SpeechRequest, answer: &Answer) {
        match request {
            SpeechRequest::Say { text, announcement } => self.say(text, announcement),
            SpeechRequest::Stop => self.stop(),
            SpeechRequest::Sample { id, text, voice } => match serde_json::from_value(voice) {
                Ok(profile) => {
                    let answer = Arc::clone(answer);
                    self.sample(
                        text,
                        Trial {
                            id,
                            profile,
                            answer,
                        },
                    );
                }
                Err(e) => {
                    let message = format!("That voice cannot be used: {e}");
                    answer(&SpeechEvent::Failed { message });
                    answer(&SpeechEvent::SampleEnded { id });
                }
            },
            SpeechRequest::EndSample => {
                let mut queue = self.lock();
                let waiting = queue.texts.iter().any(|asked| asked.trial.is_some());
                if waiting || queue.sample.is_some() {
                    queue.stop();
                }
                drop(queue);
                self.changed.notify_all();
            }
        }
    }

    /// Speaks `text` as `trial` wants it, instead of whatever is being said.
    fn sample(&self, text: String, trial: Trial) {
        let mut queue = self.lock();
        queue.stop();
        queue.texts.push_back(Asked {
            text,
            announcement: true,
            trial: Some(trial),
        });
        drop(queue);
        self.changed.notify_all();
    }

    /// Falls silent now and forgets the rest.
    pub fn stop(&self) {
        self.lock().stop();
        self.changed.notify_all();
    }

    /// Falls silent and ends [`Self::run`].
    pub fn close(&self) {
        self.stop();
        self.lock().closed = true;
        self.changed.notify_all();
    }

    /// Whether everything asked for has been made into sound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().texts.is_empty()
    }

    /// Speaks requests with `voice` into `output` until closed, or until nothing was asked for
    /// `idle` long. `told` hears about every piece.
    pub fn run(
        &self,
        voice: &dyn Voice,
        output: &Arc<Output>,
        idle: Duration,
        told: &dyn Fn(Event),
    ) {
        self.lock().output = Some(Arc::clone(output));
        let mut speaker = Speaker {
            voice,
            output,
            told,
            pace: Pace::default(),
            tail: Duration::ZERO,
            inside: false,
        };
        let mut spoke = false;
        while let Some((asked, round)) = self.next(output, idle, spoke.then_some(told)) {
            let trial = asked.trial.as_ref();
            voice.wear(trial.map(|trial| &trial.profile));
            if let Err(why) = self.speak(&mut speaker, &asked, round) {
                match trial {
                    Some(trial) => (trial.answer)(&SpeechEvent::Failed { message: why }),
                    None => told(Event::Failed(why)),
                }
            }
            spoke = true;
        }
        output.close();
    }

    /// Makes `asked` into sound, unless a stop ends `round`.
    fn speak(&self, speaker: &mut Speaker<'_>, asked: &Asked, round: u64) -> Result<(), String> {
        let text = speaker.voice.prepare(&asked.text);
        let longest = if asked.announcement {
            LONG_SENTENCE
        } else {
            usize::MAX
        };
        let mut parts = VecDeque::from(chunk_text(&text, longest));
        speaker.inside = false;
        let mut begun = false;
        while let Some(part) = parts.pop_front() {
            let mut rest = part.text.as_str();
            while !rest.is_empty() {
                let (piece, after) = if asked.announcement {
                    (rest, "")
                } else {
                    first_piece(rest, speaker.output.queued(), speaker.pace)
                };
                rest = after;
                let (pause, joined) = match part.trailing_pause {
                    _ if !after.is_empty() && ends_with_pause(piece) => (PauseKind::Clause, true),
                    _ if !after.is_empty() => (PauseKind::None, true),
                    _ if parts.is_empty() => (PauseKind::Sentence, false),
                    kind => (kind, matches!(kind, PauseKind::None | PauseKind::Clause)),
                };
                // What must follow this piece without a gap: all of an announcement, or the
                // rest of the sentence.
                let to_come: Vec<usize> = if asked.announcement && !begun {
                    parts.iter().map(|part| spoken_chars(&part.text)).collect()
                } else if speaker.inside || after.is_empty() {
                    Vec::new()
                } else {
                    vec![spoken_chars(after)]
                };
                let made = speaker.make(piece, pause, joined, &to_come)?;
                begun = begun || made.is_some();
                if !self.hand_over(speaker, made, round) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Gives `made` to the player; `false` if a stop has ended `round`.
    fn hand_over(&self, speaker: &Speaker<'_>, made: Option<Made>, round: u64) -> bool {
        let queue = self.lock();
        if queue.round != round {
            return false;
        }
        let Some(made) = made else {
            return true;
        };
        // Silence before it instead of a gap in the middle.
        let dry = speaker.output.push(&[], made.piece.wait);
        speaker.output.push(&made.samples, made.pause);
        drop(queue);
        (speaker.told)(Event::Piece(Piece { dry, ..made.piece }));
        true
    }

    /// Waits for the next text, and tells `told`, if anybody, when the sound so far has been
    /// heard. `None` when closed or idle too long.
    fn next(
        &self,
        output: &Output,
        idle: Duration,
        mut told: Option<&dyn Fn(Event)>,
    ) -> Option<(Asked, u64)> {
        let mut queue = self.lock();
        let mut since = Instant::now();
        loop {
            let queued = output.queued();
            // Its sound is over, something else was asked for, or it was stopped.
            let round = queue.round;
            let more = !queue.texts.is_empty() || queue.closed;
            let over = |(_, of): &mut (Trial, u64)| more || queued.is_zero() || *of != round;
            if let Some((trial, _)) = queue.sample.take_if(over) {
                trial.ended();
            }
            if queue.closed {
                return None;
            }
            if let Some(asked) = queue.texts.pop_front() {
                queue.sample = asked.trial.clone().map(|trial| (trial, round));
                return Some((asked, round));
            }
            if queued > Duration::ZERO {
                since = Instant::now();
            } else if let Some(told) = told.take() {
                told(Event::Silent);
            }
            let left = idle.checked_sub(since.elapsed()).filter(|l| !l.is_zero())?;
            // The end of the sound wakes nobody, and somebody may be waiting to be told of it.
            let look = if queue.sample.is_some() {
                queued.max(Duration::from_millis(5))
            } else if told.is_some() {
                queued.clamp(Duration::from_millis(20), Duration::from_secs(1))
            } else {
                Duration::from_secs(1)
            };
            queue = self
                .changed
                .wait_timeout(queue, left.min(look))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The model at work: how fast it is, and how what it said last ended.
struct Speaker<'a> {
    voice: &'a dyn Voice,
    output: &'a Output,
    told: &'a dyn Fn(Event),
    pace: Pace,
    /// The silence the sound so far ends with.
    tail: Duration,
    /// Whether the sentence goes on after the sound so far.
    inside: bool,
}

impl Speaker<'_> {
    /// Speaks `piece`, to be followed by a pause; `joined` if the sentence goes on after it.
    /// Pieces of `to_come` spoken characters have to follow it in time.
    /// `None` if nothing in it can be spoken.
    fn make(
        &mut self,
        piece: &str,
        pause: PauseKind,
        joined: bool,
        to_come: &[usize],
    ) -> Result<Option<Made>, String> {
        let began = Instant::now();
        let mut samples = self.voice.speak(piece)?;
        let made = began.elapsed();
        if samples.is_empty() {
            return Ok(None);
        }
        let length = self.output.length_of(samples.len());
        self.pace.learn(spoken_chars(piece), made, length);
        let keep = usize::try_from(self.voice.sample_rate() / JOIN_MARGIN).unwrap_or(0);
        trim(&mut samples, keep, self.inside, joined);
        let pause = self.voice.pause(pause);
        let (before, after) = edges(&samples);
        let length = self.output.length_of(samples.len());
        let piece = Piece {
            text: piece.to_owned(),
            inside: self.inside,
            made,
            length,
            wait: self.wait(length + pause, to_come),
            silence: self.tail + self.output.length_of(before),
            dry: Duration::ZERO,
        };
        self.tail = self.output.length_of(after) + pause;
        self.inside = joined;
        Ok(Some(Made {
            piece,
            samples,
            pause,
        }))
    }

    /// How long to wait before `length` of sound, so that pieces of `to_come` spoken characters
    /// can follow it without a gap.
    fn wait(&self, length: Duration, to_come: &[usize]) -> Duration {
        let queued = self.output.queued();
        // The player takes this much of the sound at once.
        let taken = if queued.is_zero() {
            LEAD
        } else {
            Duration::ZERO
        };
        let ahead = (queued + length).saturating_sub(taken);
        self.pace.shortfall(ahead, to_come.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const RATE: u32 = 8000;

    /// Says each character as 5 ms of a level that names it, after `delay`, and tells what it
    /// was asked.
    struct Fake {
        asked: Mutex<mpsc::Sender<String>>,
        delay: Duration,
    }

    impl Voice for Fake {
        fn sample_rate(&self) -> u32 {
            RATE
        }
        fn prepare(&self, text: &str) -> String {
            text.replace("Fern", "[Fern](/fɜn/)")
        }
        fn speak(&self, text: &str) -> Result<Vec<f32>, String> {
            if let Ok(asked) = self.asked.lock() {
                let _ = asked.send(text.to_owned());
            }
            std::thread::sleep(self.delay);
            if text.contains("bad") {
                return Err("cannot say that".into());
            }
            Ok(vec![0.5; text.chars().count() * 40])
        }
        fn pause(&self, kind: PauseKind) -> Duration {
            Duration::from_millis(match kind {
                PauseKind::Sentence => 10,
                PauseKind::Clause => 4,
                _ => 0,
            })
        }
        fn wear(&self, profile: Option<&Profile>) {
            if let Some(profile) = profile
                && let Ok(asked) = self.asked.lock()
            {
                let _ = asked.send(format!("as {}", profile.voice));
            }
        }
    }

    struct Rig {
        requests: Arc<Requests>,
        output: Arc<Output>,
        asked: mpsc::Receiver<String>,
        failures: mpsc::Receiver<String>,
        silences: mpsc::Receiver<Instant>,
        thread: std::thread::JoinHandle<()>,
    }

    fn rig(delay: Duration, idle: Duration) -> Rig {
        let (tx, asked) = mpsc::channel();
        let (fail, failures) = mpsc::channel();
        let (silent, silences) = mpsc::channel();
        let requests = Arc::new(Requests::default());
        let player = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
        let output = Output::start(player.to_vec(), RATE, |_| {});
        let (r, o) = (Arc::clone(&requests), Arc::clone(&output));
        let thread = std::thread::spawn(move || {
            let voice = Fake {
                asked: Mutex::new(tx),
                delay,
            };
            r.run(&voice, &o, idle, &|event| match event {
                Event::Failed(why) => {
                    let _ = fail.send(why);
                }
                Event::Silent => {
                    let _ = silent.send(Instant::now());
                }
                Event::Piece(_) => {}
            });
        });
        Rig {
            requests,
            output,
            asked,
            failures,
            silences,
            thread,
        }
    }

    const WAIT: Duration = Duration::from_secs(10);
    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn sentences_are_spoken_in_order_and_the_first_piece_is_short() -> Result<(), String> {
        let rig = rig(Duration::from_millis(5), LONG);
        let first = "This first sentence is rather long, and so it is cut early for speed.";
        rig.requests.say(first.into(), false);
        rig.requests.say("Second.".into(), false);
        let mut pieces = Vec::new();
        while pieces.last().is_none_or(|p| p != "Second.") {
            pieces.push(rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string())?);
        }
        assert!(pieces.first().is_some_and(|p| p.ends_with("long,")));
        assert_eq!(pieces.join(" "), format!("{first} Second."));
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn pronunciations_survive_cutting_a_sentence() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        rig.requests.say(
            "The newest build finished, Fern, and it is running already now.".into(),
            false,
        );
        rig.requests.say("End.".into(), false);
        let mut pieces = Vec::new();
        while pieces.last().is_none_or(|p| p != "End.") {
            pieces.push(rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string())?);
        }
        assert!(pieces.len() > 2, "{pieces:?}");
        assert!(pieces.iter().any(|p| p.contains("[Fern](/fɜn/),")));
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn a_stop_drops_the_queue_and_the_piece_being_made() -> Result<(), String> {
        let rig = rig(Duration::from_millis(150), LONG);
        rig.requests.say("One.".into(), false);
        rig.requests.say("Two.".into(), false);
        let next = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert_eq!(next()?, "One.");
        rig.requests.stop();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(rig.output.queued(), Duration::ZERO, "\"One.\" is not heard");
        assert_eq!(rig.output.first_sound(), None);
        assert!(rig.asked.try_recv().is_err(), "\"Two.\" is forgotten");
        rig.requests.say("Three.".into(), false);
        assert_eq!(next()?, "Three.");
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    /// A sample as a page sends it, and what the page hears.
    fn sample(rig: &Rig, id: u32, voice: &str, text: &str) -> mpsc::Receiver<SpeechEvent> {
        let (tx, heard) = mpsc::channel();
        let answer: Answer = Arc::new(move |event| {
            let _ = tx.send(event.clone());
        });
        let request = SpeechRequest::Sample {
            id,
            text: text.to_owned(),
            voice: serde_json::json!({ "voice": voice }),
        };
        rig.requests.take(request, &answer);
        heard
    }

    #[test]
    fn a_sample_is_spoken_with_its_own_voice_and_its_end_is_told() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        let next = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        // 300 ms of sound, and 10 ms of pause.
        let began = Instant::now();
        let heard = sample(&rig, 5, "af_sky", &"x".repeat(60));
        assert_eq!((next()?, next()?.len()), ("as af_sky".into(), 60));
        let end = heard.recv_timeout(WAIT).map_err(|e| e.to_string())?;
        assert_eq!(end, SpeechEvent::SampleEnded { id: 5 });
        // It is fed 200 ms ahead of the listener.
        assert!(
            began.elapsed() >= Duration::from_millis(100),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(rig.output.queued(), Duration::ZERO);
        // The chosen voice speaks again.
        rig.requests.say("Hi.".into(), false);
        assert_eq!(next()?, "Hi.");
        // A failure goes to who asked, and is an end as well.
        let heard = sample(&rig, 6, "af_sky", "bad");
        let told = [heard.recv_timeout(WAIT), heard.recv_timeout(WAIT)];
        let failed = SpeechEvent::Failed {
            message: "cannot say that".into(),
        };
        assert_eq!(told, [Ok(failed), Ok(SpeechEvent::SampleEnded { id: 6 })]);
        assert!(rig.failures.try_recv().is_err());
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn a_sample_takes_the_place_of_the_one_before() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        let long = "x".repeat(4000);
        let first = sample(&rig, 1, "af_sky", &long);
        while rig.output.first_sound().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let second = sample(&rig, 2, "af_nova", &long);
        let end = |heard: &mpsc::Receiver<SpeechEvent>| heard.recv_timeout(WAIT);
        assert_eq!(end(&first), Ok(SpeechEvent::SampleEnded { id: 1 }));
        rig.requests.take(
            SpeechRequest::EndSample,
            &(Arc::new(|_: &SpeechEvent| {}) as Answer),
        );
        assert_eq!(end(&second), Ok(SpeechEvent::SampleEnded { id: 2 }));
        assert_eq!(
            rig.output.queued(),
            Duration::ZERO,
            "20 s of sound are gone"
        );
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn ending_a_sample_leaves_everything_else_alone() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        rig.requests.say("x".repeat(4000), false);
        while rig.output.first_sound().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let quiet: Answer = Arc::new(|_: &SpeechEvent| {});
        rig.requests.take(SpeechRequest::EndSample, &quiet);
        assert!(
            rig.output.queued() > Duration::from_secs(1),
            "a reply goes on"
        );
        let (tx, heard) = mpsc::channel();
        let answer: Answer = Arc::new(move |event| {
            let _ = tx.send(event.clone());
        });
        let voice = serde_json::json!({ "speed": "fast" });
        let odd = SpeechRequest::Sample {
            id: 3,
            text: "Hi.".into(),
            voice,
        };
        rig.requests.take(odd, &answer);
        assert!(matches!(heard.try_recv(), Ok(SpeechEvent::Failed { .. })));
        assert_eq!(heard.try_recv(), Ok(SpeechEvent::SampleEnded { id: 3 }));
        assert!(
            rig.output.queued() > Duration::from_secs(1),
            "nor does a broken one stop it"
        );
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn a_profile_reaches_the_model_unchanged() {
        let peppy = crate::built_in::BUILT_IN
            .iter()
            .find(|b| b.name == "PeppyCheerleader");
        let mut profile = peppy
            .map(crate::built_in::BuiltIn::profile)
            .unwrap_or_default();
        profile.accent = Accent::British;
        let p = params(&profile);
        assert_eq!(p.voice, "af_bella");
        assert_eq!(
            p.blends,
            [("zf_xiaoyi".to_owned(), 0.35), ("jf_alpha".to_owned(), 0.3)]
        );
        assert!((p.speed - 1.2).abs() < 1e-6 && (p.pause_scale - 0.55).abs() < 1e-6);
        assert_eq!(
            (p.target_rms_db, p.dialect),
            (Some(-18.0), Some(Dialect::EnGb))
        );
        // What say.conf changes is what the library does by itself.
        let (ours, theirs) = (params(&Profile::default()), VoiceParams::default());
        assert_eq!(format!("{ours:?}"), format!("{theirs:?}"));
        for one in crate::built_in::BUILT_IN {
            assert!(params(&one.profile()).validate().is_ok(), "{}", one.name);
        }
    }

    #[test]
    fn a_failure_is_reported_and_the_next_sentence_still_spoken() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        rig.requests.say("bad".into(), false);
        rig.requests.say("Good.".into(), false);
        let failure = rig.failures.recv_timeout(WAIT).map_err(|e| e.to_string())?;
        assert_eq!(failure, "cannot say that");
        let asked = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert_eq!((asked()?, asked()?), ("bad".into(), "Good.".into()));
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn it_tells_when_everything_has_been_heard_and_only_then() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        let quiet = || rig.silences.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert!(rig.silences.try_recv().is_err(), "nothing was asked for");
        // Two texts of half a second each; then one that cannot be spoken.
        let began = Instant::now();
        rig.requests.say("x".repeat(100), false);
        rig.requests.say("y".repeat(100), false);
        let over = quiet()?.duration_since(began);
        assert!(over > Duration::from_millis(700), "after {over:?}");
        assert!(rig.silences.try_recv().is_err(), "once");
        rig.requests.say("bad".into(), false);
        quiet()?;
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn it_ends_when_idle_but_not_while_speaking() {
        let rig = rig(Duration::ZERO, Duration::from_millis(300));
        // Two seconds of sound.
        rig.requests.say("x".repeat(400), false);
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!rig.thread.is_finished(), "still playing");
        let began = Instant::now();
        while !rig.thread.is_finished() && began.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(rig.thread.is_finished());
    }

    /// What `texts` became, as `--measure` sees it, with a model that takes `delay` per piece.
    fn measured(delay: u64, announcement: bool, texts: &[&str]) -> Result<String, String> {
        let (tx, _asked) = mpsc::channel();
        let voice = Fake {
            asked: Mutex::new(tx),
            delay: Duration::from_millis(delay),
        };
        let player = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
        let output = Output::start(player.to_vec(), RATE, |_| {});
        let say = |text: &&str| SpeechRequest::Say {
            text: (*text).to_owned(),
            announcement,
        };
        crate::measure::measure(&voice, &output, texts.iter().map(say).collect())
    }

    const LONG_TEXT: &str = "Fern, the first of these sentences has a comma, and goes on for a \
                             good while after it. Short one. And here is the last of them, at last.";

    #[test]
    fn an_announcement_is_cut_only_at_sentence_ends_and_a_reply_inside_too() -> Result<(), String> {
        let report = measured(0, true, &[LONG_TEXT])?;
        assert!(report.contains("\n0 joins inside sentences"), "{report}");
        assert_eq!(report.matches("\nstart ").count(), 3, "{report}");
        let report = measured(0, false, &[LONG_TEXT])?;
        assert!(!report.contains("\n0 joins inside sentences"), "{report}");
        // The pause after each sentence but the first one's start: there is one between them now.
        assert_eq!(
            report.matches("start  silence  10 ms").count(),
            2,
            "{report}"
        );
        Ok(())
    }

    #[test]
    fn a_very_long_sentence_of_an_announcement_is_cut_at_a_comma() -> Result<(), String> {
        let clause = "this part of the sentence has no other comma in it at all, ";
        let report = measured(0, true, &[&clause.repeat(5)])?;
        assert!(report.contains("\n1 joins inside sentences"), "{report}");
        // The pause of a comma.
        assert!(report.contains("  join silence   4 ms"), "{report}");
        Ok(())
    }

    #[test]
    fn an_announcement_waits_until_it_can_be_spoken_without_a_gap() -> Result<(), String> {
        // Each piece takes 300 ms to make; the first lasts only 15 ms.
        let texts = ["Hi. Here is a sentence which lasts for about a third of a second or so."];
        let report = measured(300, true, &texts)?;
        assert!(report.contains(" 0 ms run dry"), "{report}");
        let first = report.lines().next().unwrap_or_default();
        assert!(!first.starts_with("first sound after 0.3"), "{report}");
        let report = measured(300, false, &texts)?;
        assert!(!report.contains(" 0 ms run dry"), "{report}");
        Ok(())
    }

    #[test]
    fn a_reply_waits_before_a_sentence_rather_than_in_it() -> Result<(), String> {
        // Its first piece lasts 175 ms, and making the second takes 300 ms.
        let text = "This first sentence is rather long, and so it is cut early for speed.";
        let report = measured(300, false, &[text])?;
        assert!(
            report.contains("\n1 joins inside sentences, 0 ms run dry"),
            "{report}"
        );
        Ok(())
    }

    #[test]
    fn a_stop_ends_all_sentences_of_an_announcement() -> Result<(), String> {
        let rig = rig(Duration::from_millis(300), LONG);
        rig.requests.say("One. Two. Three.".into(), true);
        let next = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert_eq!(next()?, "One.");
        rig.requests.stop();
        rig.requests.say("Four.".into(), true);
        assert_eq!(next()?, "Four.");
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn silence_at_joins_is_trimmed_but_not_at_sentence_ends() -> Result<(), String> {
        /// 50 ms of silence around every piece.
        struct Padded;
        impl Voice for Padded {
            fn sample_rate(&self) -> u32 {
                RATE
            }
            fn prepare(&self, text: &str) -> String {
                text.to_owned()
            }
            fn speak(&self, text: &str) -> Result<Vec<f32>, String> {
                let speech = vec![0.5; text.chars().count() * 40];
                Ok([vec![0.0; 400], speech, vec![0.0; 400]].concat())
            }
            fn pause(&self, kind: PauseKind) -> Duration {
                Duration::from_millis(if kind == PauseKind::None { 0 } else { 100 })
            }
            fn wear(&self, _: Option<&Profile>) {}
        }
        let player = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
        let output = Output::start(player.to_vec(), RATE, |_| {});
        let requests = [
            "The newest build finished with no warnings at all today.",
            "Yes.",
        ];
        let requests = requests.map(|text| SpeechRequest::Say {
            text: text.to_owned(),
            announcement: false,
        });
        let report = crate::measure::measure(&Padded, &output, requests.to_vec())?;
        assert!(report.contains("start  silence  50 ms"), "{report}");
        // 5 ms on each side.
        assert!(report.contains("  join silence  10 ms"), "{report}");
        assert!(report.contains("start  silence 200 ms"), "{report}");
        Ok(())
    }
}
