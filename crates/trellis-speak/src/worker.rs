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
use cadenzia::{CadenziaError, PauseKind, TtsEngine, VoiceParams};

use trellis_proto::speech::SpeechRequest;

use crate::pieces::{Pace, ends_with_pause, first_piece, spoken_chars};
use crate::player::{LEAD, Output};
use crate::quiet::{edges, trim};
use crate::settings::{Settings, Watched};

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
}

/// The cadenzia voice.
#[derive(Debug)]
pub struct Cadenzia {
    engine: TtsEngine,
    settings: Mutex<Watched>,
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
            named.or_else(|| found.as_ref().map(|f| pick(f).clone()))
        };
        let model = or_found(settings.model, |f| &f.model_path);
        let voices = or_found(settings.voices, |f| &f.voices_path);
        let (Some(model), Some(voices)) = (model, voices) else {
            return Err(
                "The voice model is missing. Name its files with --model and --voices in \
                 ~/.config/cadenzia/say.conf, or put them in ~/.cache/cadenzia/kokoro-v1.0"
                    .to_owned(),
            );
        };
        for file in [&model, &voices] {
            if !file.is_file() {
                return Err(format!("The voice file {} is missing", file.display()));
            }
        }
        let engine = TtsEngine::builder()
            .threads(settings.threads)
            .model_path(model)
            .voices_path(voices)
            .build()
            .map_err(|e| format!("The voice cannot be loaded: {e}"))?;
        let voice = Self {
            engine,
            settings: Mutex::new(watched),
        };
        voice.speak("Ready when you are.")?;
        Ok(voice)
    }

    /// The settings as the user's files say now.
    fn settings<T>(&self, pick: impl FnOnce(&Settings) -> T) -> T {
        let mut watched = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        pick(watched.current())
    }
}

impl Voice for Cadenzia {
    fn sample_rate(&self) -> u32 {
        self.engine.sample_rate()
    }

    fn prepare(&self, text: &str) -> String {
        self.settings(|s| s.lexicon.apply(&crate::units::spell_out(text)))
    }

    fn speak(&self, text: &str) -> Result<Vec<f32>, String> {
        if !text.contains(char::is_alphanumeric) {
            return Ok(Vec::new());
        }
        let mut made = self
            .engine
            .synthesize(text, &self.settings(|s| s.params.clone()));
        if let Err(CadenziaError::VoiceNotFound { .. } | CadenziaError::InvalidParameter { .. }) =
            made
        {
            // A mistake in say.conf: rather another voice than none.
            made = self.engine.synthesize(text, &VoiceParams::default());
        }
        match made {
            Ok(audio) => Ok(audio.samples),
            Err(CadenziaError::EmptyInput) => Ok(Vec::new()),
            Err(e) => Err(format!("The voice failed: {e}")),
        }
    }

    fn pause(&self, kind: PauseKind) -> Duration {
        let ms = kind.effective_millis(self.settings(|s| s.params.pause_scale));
        Duration::from_secs_f32((ms / 1000.0).clamp(0.0, 5.0))
    }
}

/// A text to speak.
#[derive(Debug)]
struct Asked {
    text: String,
    announcement: bool,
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
            queue.texts.push_back(Asked { text, announcement });
        }
        drop(queue);
        self.changed.notify_all();
    }

    /// Does what `request` asks.
    pub fn take(&self, request: SpeechRequest) {
        match request {
            SpeechRequest::Say { text, announcement } => self.say(text, announcement),
            SpeechRequest::Stop => self.stop(),
        }
    }

    /// Falls silent now and forgets the rest.
    pub fn stop(&self) {
        let mut queue = self.lock();
        queue.texts.clear();
        queue.round += 1;
        // Under the lock, so the model's thread cannot add to an output just silenced.
        if let Some(output) = &queue.output {
            output.silence();
        }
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
            self.speak(&mut speaker, &asked, round);
            spoke = true;
        }
        output.close();
    }

    /// Makes `asked` into sound, unless a stop ends `round`.
    fn speak(&self, speaker: &mut Speaker<'_>, asked: &Asked, round: u64) {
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
                let made = match speaker.make(piece, pause, joined, &to_come) {
                    Ok(made) => made,
                    Err(why) => {
                        (speaker.told)(Event::Failed(why));
                        return;
                    }
                };
                begun = begun || made.is_some();
                if !self.hand_over(speaker, made, round) {
                    return;
                }
            }
        }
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
            if queue.closed {
                return None;
            }
            if let Some(text) = queue.texts.pop_front() {
                return Some((text, queue.round));
            }
            let queued = output.queued();
            if queued > Duration::ZERO {
                since = Instant::now();
            } else if let Some(told) = told.take() {
                told(Event::Silent);
            }
            // The end of the sound wakes nobody.
            let look = if told.is_some() {
                queued.clamp(Duration::from_millis(20), Duration::from_secs(1))
            } else {
                Duration::from_secs(1)
            };
            let left = idle.checked_sub(since.elapsed()).filter(|l| !l.is_zero())?;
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
            text.replace("Zach", "[Zach](/zæk/)")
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
            "The newest build finished, Zach, and it is running already now.".into(),
            false,
        );
        rig.requests.say("End.".into(), false);
        let mut pieces = Vec::new();
        while pieces.last().is_none_or(|p| p != "End.") {
            pieces.push(rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string())?);
        }
        assert!(pieces.len() > 2, "{pieces:?}");
        assert!(pieces.iter().any(|p| p.contains("[Zach](/zæk/),")));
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

    const LONG_TEXT: &str = "Zach, the first of these sentences has a comma, and goes on for a \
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
