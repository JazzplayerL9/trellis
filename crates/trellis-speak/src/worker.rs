//! From requests to sound: the queue, the model's thread and the stop.
//!
//! A stop has to win against everything under way. Each one starts a new *round*; what the
//! model finishes for an earlier round is thrown away. (A piece being made cannot be
//! interrupted, but pieces are short, and nobody hears it.)

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cadenzia::{CadenziaError, PauseKind, TtsEngine, VoiceParams};

use trellis_proto::speech::SpeechRequest;

use crate::pieces::{first_piece, limit};
use crate::player::Output;
use crate::settings::{Settings, Watched};

/// How long the process stays, with the model in memory, after the last request.
pub const IDLE_EXIT: Duration = Duration::from_mins(5);

/// Most texts waiting to be spoken.
pub const MAX_WAITING: usize = 200;

/// First guess of the seconds the model needs per character, until it has been measured.
const FIRST_GUESS: f32 = 0.02;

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
    /// The pause after a sentence.
    fn sentence_pause(&self) -> Duration;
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
        self.settings(|s| s.lexicon.apply(text))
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

    fn sentence_pause(&self) -> Duration {
        let ms = PauseKind::Sentence.effective_millis(self.settings(|s| s.params.pause_scale));
        Duration::from_secs_f32((ms / 1000.0).clamp(0.0, 5.0))
    }
}

#[derive(Debug, Default)]
struct Queue {
    texts: VecDeque<String>,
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

    /// Speaks `text` after what was asked for before. With [`MAX_WAITING`] texts waiting it is
    /// dropped: whoever sends that much is not being listened to.
    pub fn say(&self, text: String) {
        let mut queue = self.lock();
        if queue.texts.len() < MAX_WAITING {
            queue.texts.push_back(text);
        }
        drop(queue);
        self.changed.notify_all();
    }

    /// Does what `request` asks.
    pub fn take(&self, request: SpeechRequest) {
        match request {
            SpeechRequest::Say { text } => self.say(text),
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
    /// `idle` long. `failed` is told about pieces that could not be spoken.
    pub fn run(
        &self,
        voice: &dyn Voice,
        output: &Arc<Output>,
        idle: Duration,
        failed: &dyn Fn(String),
    ) {
        self.lock().output = Some(Arc::clone(output));
        let mut secs_per_char = FIRST_GUESS;
        while let Some((text, round)) = self.next(output, idle) {
            let text = voice.prepare(&text);
            let pause = voice.sentence_pause();
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let room = limit(output.queued().as_secs_f32(), secs_per_char);
                let (piece, after) = first_piece(rest, room);
                let began = Instant::now();
                let made = voice.speak(piece);
                // At most a few hundred characters.
                #[allow(clippy::cast_precision_loss)]
                let chars = piece.chars().count().max(1) as f32;
                // Follow the machine's speed, slower at once and faster with care.
                let now = began.elapsed().as_secs_f32() / chars;
                secs_per_char = now.max(f32::midpoint(secs_per_char, now));
                rest = after;
                let samples = match made {
                    Ok(samples) => samples,
                    Err(why) => {
                        failed(why);
                        break;
                    }
                };
                let queue = self.lock();
                if queue.round != round {
                    break;
                }
                let pause = if rest.is_empty() {
                    pause
                } else {
                    Duration::ZERO
                };
                if !samples.is_empty() {
                    output.push(&samples, pause);
                }
                drop(queue);
            }
        }
        output.close();
    }

    /// Waits for the next text. `None` when closed or idle too long.
    fn next(&self, output: &Output, idle: Duration) -> Option<(String, u64)> {
        let mut queue = self.lock();
        let mut since = Instant::now();
        loop {
            if queue.closed {
                return None;
            }
            if let Some(text) = queue.texts.pop_front() {
                return Some((text, queue.round));
            }
            if output.queued() > Duration::ZERO {
                since = Instant::now();
            }
            let left = idle.checked_sub(since.elapsed()).filter(|l| !l.is_zero())?;
            queue = self
                .changed
                .wait_timeout(queue, left.min(Duration::from_secs(1)))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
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
        fn sentence_pause(&self) -> Duration {
            Duration::from_millis(10)
        }
    }

    struct Rig {
        requests: Arc<Requests>,
        output: Arc<Output>,
        asked: mpsc::Receiver<String>,
        failures: mpsc::Receiver<String>,
        thread: std::thread::JoinHandle<()>,
    }

    fn rig(delay: Duration, idle: Duration) -> Rig {
        let (tx, asked) = mpsc::channel();
        let (fail, failures) = mpsc::channel();
        let requests = Arc::new(Requests::default());
        let player = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
        let output = Output::start(player.to_vec(), RATE, |_| {});
        let (r, o) = (Arc::clone(&requests), Arc::clone(&output));
        let thread = std::thread::spawn(move || {
            let voice = Fake {
                asked: Mutex::new(tx),
                delay,
            };
            r.run(&voice, &o, idle, &|why| {
                let _ = fail.send(why);
            });
        });
        Rig {
            requests,
            output,
            asked,
            failures,
            thread,
        }
    }

    const WAIT: Duration = Duration::from_secs(10);
    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn sentences_are_spoken_in_order_and_the_first_piece_is_short() -> Result<(), String> {
        let rig = rig(Duration::from_millis(5), LONG);
        let first = "This first sentence is rather long, and so it is cut early for speed.";
        rig.requests.say(first.into());
        rig.requests.say("Second.".into());
        let mut pieces = Vec::new();
        while pieces.last().is_none_or(|p| p != "Second.") {
            pieces.push(rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string())?);
        }
        assert!(pieces.first().is_some_and(|p| p.chars().count() <= 34));
        assert_eq!(pieces.join(" "), format!("{first} Second."));
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn pronunciations_survive_cutting_a_sentence() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        rig.requests
            .say("The newest build finished, Zach, and it is running already now.".into());
        rig.requests.say("End.".into());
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
        rig.requests.say("One.".into());
        rig.requests.say("Two.".into());
        let next = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert_eq!(next()?, "One.");
        rig.requests.stop();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(rig.output.queued(), Duration::ZERO, "\"One.\" is not heard");
        assert_eq!(rig.output.first_sound(), None);
        assert!(rig.asked.try_recv().is_err(), "\"Two.\" is forgotten");
        rig.requests.say("Three.".into());
        assert_eq!(next()?, "Three.");
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn a_failure_is_reported_and_the_next_sentence_still_spoken() -> Result<(), String> {
        let rig = rig(Duration::ZERO, LONG);
        rig.requests.say("bad".into());
        rig.requests.say("Good.".into());
        let failure = rig.failures.recv_timeout(WAIT).map_err(|e| e.to_string())?;
        assert_eq!(failure, "cannot say that");
        let asked = || rig.asked.recv_timeout(WAIT).map_err(|e| e.to_string());
        assert_eq!((asked()?, asked()?), ("bad".into(), "Good.".into()));
        rig.requests.close();
        rig.thread.join().map_err(|_| "worker panicked")?;
        Ok(())
    }

    #[test]
    fn it_ends_when_idle_but_not_while_speaking() {
        let rig = rig(Duration::ZERO, Duration::from_millis(300));
        // Two seconds of sound.
        rig.requests.say("x".repeat(400));
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!rig.thread.is_finished(), "still playing");
        let began = Instant::now();
        while !rig.thread.is_finished() && began.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(rig.thread.is_finished());
    }
}
