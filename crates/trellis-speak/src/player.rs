//! Playing samples through a player process, in real time, and falling silent at once.
//!
//! [`Output`] holds the samples still to be played. A feeder thread hands them to the player's
//! stdin only [`LEAD`] ahead of when they are heard. So a stop loses nothing but that: the
//! player is killed, and with it the little it had buffered.
//!
//! The player is started for the first samples and ended after [`QUIET`] without any. Until then
//! it is fed silence: `pw-cat` blocks until a whole buffer has arrived, so the end of a sentence
//! would otherwise wait for the start of the next one.

use std::collections::VecDeque;
use std::io::Write as _;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How far ahead of the listener the player is fed.
pub const LEAD: Duration = Duration::from_millis(200);

/// How long the player is kept, playing silence, after the last sample.
pub const QUIET: Duration = Duration::from_millis(1500);

/// Length of one write.
const STEP: Duration = Duration::from_millis(20);

/// The usual player: `PipeWire`'s, reading raw samples from stdin.
#[must_use]
pub fn default_player(sample_rate: u32) -> Vec<String> {
    let rate = sample_rate.to_string();
    [
        "pw-cat",
        "--playback",
        "--raw",
        "--format",
        "s16",
        "--channels",
        "1",
        "--rate",
        rate.as_str(),
        "--latency",
        "40ms",
        "-",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct Queue {
    samples: VecDeque<i16>,
    /// Grows with every [`Output::silence`], so the feeder can tell a killed player from a
    /// broken one.
    silenced: u64,
    closed: bool,
    /// When the first sample was handed over since [`Output::silence`] or the last pause.
    first_sound: Option<Instant>,
    /// Samples of silence played since the queue ran empty.
    dry: usize,
}

/// Audio on its way to the listener.
#[derive(Debug)]
pub struct Output {
    queue: Mutex<Queue>,
    player: Mutex<Option<Child>>,
    argv: Vec<String>,
    sample_rate: u32,
}

impl Output {
    /// An output at `sample_rate` (mono) through the program `argv`, and its feeder thread.
    /// `failed` is called with a sentence for the user when the player cannot be used.
    #[must_use]
    pub fn start(
        argv: Vec<String>,
        sample_rate: u32,
        failed: impl Fn(String) + Send + 'static,
    ) -> Arc<Self> {
        let out = Arc::new(Self {
            queue: Mutex::default(),
            player: Mutex::default(),
            argv,
            sample_rate: sample_rate.max(1),
        });
        let feeder = Arc::clone(&out);
        std::thread::spawn(move || feeder.feed(&failed));
        out
    }

    /// Adds samples (`-1.0..=1.0`) and then `pause` of silence. Returns how long the player has
    /// been waiting for them, with nothing left to play.
    pub fn push(&self, samples: &[f32], pause: Duration) -> Duration {
        let pause = self.samples_in(pause);
        let mut queue = lock(&self.queue);
        queue.samples.extend(samples.iter().map(|s| to_i16(*s)));
        queue.samples.extend(std::iter::repeat_n(0, pause));
        let dry = std::mem::take(&mut queue.dry);
        drop(queue);
        self.length_of(dry)
    }

    /// How long the queued audio lasts.
    #[must_use]
    pub fn queued(&self) -> Duration {
        self.length_of(lock(&self.queue).samples.len())
    }

    /// When the current stretch of speech began to be played, if it has.
    #[must_use]
    pub fn first_sound(&self) -> Option<Instant> {
        lock(&self.queue).first_sound
    }

    /// Drops everything queued and ends the player now.
    pub fn silence(&self) {
        {
            let mut queue = lock(&self.queue);
            queue.samples.clear();
            queue.silenced += 1;
            queue.first_sound = None;
            queue.dry = 0;
        }
        self.kill_player();
    }

    /// Silences the output and ends the feeder thread.
    pub fn close(&self) {
        lock(&self.queue).closed = true;
        self.silence();
    }

    fn kill_player(&self) {
        let child = lock(&self.player).take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn samples_in(&self, time: Duration) -> usize {
        let samples = time.as_millis() * u128::from(self.sample_rate) / 1000;
        usize::try_from(samples).unwrap_or(0)
    }

    /// How long `samples` samples last.
    #[must_use]
    pub fn length_of(&self, samples: usize) -> Duration {
        let nanos = u128::try_from(samples).unwrap_or(0) * 1_000_000_000;
        Duration::from_nanos(
            u64::try_from(nanos / u128::from(self.sample_rate)).unwrap_or(u64::MAX),
        )
    }

    /// Starts the player unless speech was silenced since `silenced`.
    fn start_player(&self, silenced: u64) -> Result<Option<ChildStdin>, String> {
        let (program, args) = self.argv.split_first().ok_or("no player is configured")?;
        let mut player = lock(&self.player);
        if lock(&self.queue).silenced != silenced {
            return Ok(None);
        }
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Cannot play sound with {program}: {e}"))?;
        let stdin = child.stdin.take();
        *player = Some(child);
        drop(player);
        Ok(stdin)
    }

    /// Lets the player finish what it has, then reaps it. A player that hangs is killed.
    fn finish_player(&self, stdin: ChildStdin) {
        drop(stdin);
        let deadline = Instant::now() + LEAD + Duration::from_secs(1);
        while Instant::now() < deadline {
            let running = lock(&self.player)
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
            if !running {
                break;
            }
            std::thread::sleep(STEP);
        }
        self.kill_player();
    }

    /// The next [`STEP`] of samples, and whether any were queued.
    fn next_step(&self) -> (Vec<i16>, bool) {
        let step = self.samples_in(STEP).max(1);
        let mut queue = lock(&self.queue);
        let take = step.min(queue.samples.len());
        let mut out: Vec<i16> = queue.samples.drain(..take).collect();
        if take > 0 && queue.first_sound.is_none() {
            queue.first_sound = Some(Instant::now());
        }
        if queue.first_sound.is_some() {
            queue.dry += step - take;
        }
        drop(queue);
        out.resize(step, 0);
        (out, take > 0)
    }

    fn feed(&self, failed: &dyn Fn(String)) {
        loop {
            let (closed, empty, silenced) = {
                let queue = lock(&self.queue);
                (queue.closed, queue.samples.is_empty(), queue.silenced)
            };
            if closed {
                return;
            }
            if empty {
                std::thread::sleep(STEP);
                continue;
            }
            let problem = match self.start_player(silenced) {
                Ok(Some(stdin)) => self.play(stdin).err().map(|e| {
                    let program = self.argv.first().map_or("the player", String::as_str);
                    format!("{program} stopped playing: {e}")
                }),
                Ok(None) => None,
                Err(why) => Some(why),
            };
            if let Some(why) = problem
                && lock(&self.queue).silenced == silenced
            {
                self.silence();
                failed(why);
            }
        }
    }

    /// Feeds one player until speech pauses. An error means the player went away.
    fn play(&self, mut stdin: ChildStdin) -> std::io::Result<()> {
        let mut started = Instant::now();
        let mut written = 0_usize;
        let mut quiet_since = None;
        loop {
            let ahead = self.length_of(written).checked_sub(started.elapsed());
            if let Some(early) = ahead.and_then(|ahead| ahead.checked_sub(LEAD)) {
                std::thread::sleep(early.max(Duration::from_millis(1)));
                continue;
            }
            if ahead.is_none() {
                // Behind (just started, or this thread did not get to run): count from now.
                (started, written) = (Instant::now(), 0);
            }
            let (step, sound) = self.next_step();
            if sound {
                quiet_since = None;
            } else if quiet_since.get_or_insert_with(Instant::now).elapsed() >= QUIET {
                let mut queue = lock(&self.queue);
                (queue.first_sound, queue.dry) = (None, 0);
                drop(queue);
                self.finish_player(stdin);
                return Ok(());
            }
            let bytes: Vec<u8> = step.iter().flat_map(|s| s.to_le_bytes()).collect();
            stdin.write_all(&bytes)?;
            written = written.saturating_add(step.len());
        }
    }
}

fn to_i16(sample: f32) -> i16 {
    // In range by the clamp; NaN becomes 0.
    #[allow(clippy::cast_possible_truncation)]
    let sample = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
    sample
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const RATE: u32 = 8000;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> std::io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-play-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A player that notes its pid and writes what it is given to `heard`.
    fn recorder(dir: &Path) -> Vec<String> {
        let at = dir.display();
        vec![
            "sh".into(),
            "-c".into(),
            format!("echo $$ >> '{at}/pids'; exec cat >> '{at}/heard'"),
        ]
    }

    fn heard(dir: &Path) -> Vec<i16> {
        std::fs::read(dir.join("heard"))
            .unwrap_or_default()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect()
    }

    fn pids(dir: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(dir.join("pids")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn eventually(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn samples_arrive_in_order_without_gaps_and_the_player_ends_after_a_pause() -> TestResult {
        let dir = Dir::new("order")?;
        let out = Output::start(recorder(&dir.0), RATE, |_| {});
        // 0.3 s, then more before that has been played: one unbroken stretch.
        let ramp: Vec<f32> = (1_u16..=2400).map(|i| f32::from(i) / 32767.0).collect();
        out.push(&ramp, Duration::ZERO);
        std::thread::sleep(Duration::from_millis(60));
        out.push(&[0.5; 800], Duration::from_millis(100));
        assert!(out.first_sound().is_some());
        let one = || pids(&dir.0).first().cloned();
        assert!(eventually(|| {
            one().is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists())
        }));
        let heard = heard(&dir.0);
        let want: Vec<i16> = (1..=2400).chain([16384; 800]).chain([0; 800]).collect();
        assert_eq!(heard.get(..want.len()), Some(want.as_slice()));
        assert!(heard.iter().skip(want.len()).all(|s| *s == 0));
        assert_eq!(pids(&dir.0).len(), 1);
        assert_eq!(out.first_sound(), None);
        out.close();
        Ok(())
    }

    #[test]
    fn silence_ends_the_player_at_once_and_speech_can_start_again() -> TestResult {
        let dir = Dir::new("stop")?;
        let (tx, rx) = mpsc::channel();
        let out = Output::start(recorder(&dir.0), RATE, move |why| {
            let _ = tx.send(why);
        });
        out.push(&vec![0.25; 80_000], Duration::ZERO);
        assert!(eventually(|| heard(&dir.0).len() > 800));
        let began = Instant::now();
        out.silence();
        assert!(began.elapsed() < Duration::from_millis(500));
        let first = pids(&dir.0).concat();
        assert!(!Path::new(&format!("/proc/{first}")).exists());
        let after = heard(&dir.0).len();
        // Only a little ahead of real time was ever handed over.
        assert!(after < 80_000 / 2, "{after}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(heard(&dir.0).len(), after, "nothing more is played");
        assert_eq!(out.queued(), Duration::ZERO);

        out.push(&[0.5; 100], Duration::ZERO);
        assert!(eventually(|| heard(&dir.0).get(after) == Some(&16384)));
        assert_eq!(pids(&dir.0).len(), 2);
        out.close();
        assert!(rx.try_recv().is_err(), "a stop is no failure");
        Ok(())
    }

    #[test]
    fn a_missing_or_dying_player_is_reported_once_per_try() {
        for argv in [
            vec!["/nonexistent/player".to_owned()],
            vec!["false".to_owned()],
        ] {
            let (tx, rx) = mpsc::channel();
            let out = Output::start(argv.clone(), RATE, move |why| {
                let _ = tx.send(why);
            });
            out.push(&vec![0.5; 40_000], Duration::ZERO);
            let why = rx.recv_timeout(Duration::from_secs(10)).unwrap_or_default();
            assert!(argv.first().is_some_and(|p| why.contains(p)), "{why}");
            assert_eq!(out.queued(), Duration::ZERO, "given up on");
            assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
            out.close();
        }
    }

    #[test]
    fn samples_are_clamped() {
        assert_eq!(
            [2.0, -2.0, 0.0, f32::NAN].map(to_i16),
            [i16::MAX, -i16::MAX, 0, 0]
        );
    }
}
