//! Recording from the microphone, only while the user is talking.
//!
//! `pw-record` writes raw samples to a pipe; they are kept in memory and never touch the disk.
//! The microphone is open exactly as long as that process lives, and it is the leader of its
//! own process group, so it can always be ended ([`Group`]).
//!
//! Three things end it without the panel's event loop, which may be stuck: a [`Stopper`] in the
//! hands of another thread, the clock ([`Limits`]), and the kernel if the panel dies. The event
//! loop also has to say again and again that it still watches the key.
//!
//! # Research
//! `pw-cat(1)` and its source (`PipeWire` 1.6, MIT): `-` with `--raw` writes to stdout, SIGTERM
//! ends it cleanly, no `--target` means the default source, and `--latency` sets how much is
//! delivered at once. Without any source it connects and waits, so silence on the pipe, not an
//! exit, is how a missing microphone shows.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::super::group::Group;
use super::audio::{RATE, Sound, is_dead, level, wipe};
use super::program::system;

/// Longest recording, in seconds.
pub const MAX_SECONDS: usize = 60;

/// How long `pw-record` gets to end by itself.
const GRACE: Duration = Duration::from_millis(500);

/// Bytes read at once: 50 ms.
const CHUNK: usize = RATE / 10;

/// What the recorder reports, from its own thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Captured {
    /// Sound arrived: how loud, and whether it was nothing but zeros.
    Chunk {
        /// Meter level, 0 to 1.
        level: f32,
        /// All samples were zero.
        dead: bool,
    },
    /// The recording is over and the microphone closed.
    Done {
        /// All of it.
        samples: Sound<i16>,
        /// It was ended by a limit, not by the user.
        full: bool,
    },
}

/// The command that records from the default microphone.
#[must_use]
pub fn default_command() -> Vec<String> {
    [
        system("pw-record").as_str(),
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "s16",
        "--latency",
        "30ms",
        "--media-role",
        "Communication",
        "-",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// When a recording ends by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most samples kept.
    pub samples: usize,
    /// Longest the microphone may be open, by the clock: a stream may deliver nothing.
    pub open: Duration,
    /// Longest it may stay open without [`Recorder::still_held`].
    pub unattended: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            samples: MAX_SECONDS * RATE,
            open: Duration::from_secs(60),
            unattended: Duration::from_secs(3),
        }
    }
}

/// Closes a recording's microphone, from any thread.
#[derive(Debug, Clone)]
pub struct Stopper {
    group: Group,
    cancelled: Arc<AtomicBool>,
}

impl Stopper {
    /// Closes the microphone; [`Captured::Done`] follows with what it had sent.
    pub fn finish(&self) {
        self.group.stop(GRACE);
    }

    /// Closes the microphone at once and discards the sound; nothing follows.
    pub fn discard(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.group.stop(Duration::ZERO);
    }
}

/// A recording under way. Dropping it closes the microphone and discards the sound.
#[derive(Debug)]
pub struct Recorder {
    stopper: Stopper,
    attended: Arc<Mutex<Instant>>,
}

impl Recorder {
    /// Starts `command`, which writes samples to its stdout. Call it on a thread that lives on:
    /// the microphone closes when that thread ends.
    ///
    /// # Errors
    /// A sentence if it cannot be started.
    pub fn start(
        command: &[String],
        limits: Limits,
        tell: impl Fn(Captured) + Send + 'static,
    ) -> Result<Self, String> {
        let (program, args) = command.split_first().ok_or("No recorder is set.")?;
        let mut process = Command::new(program);
        process
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (group, mut child) = Group::spawn_bound(&mut process)
            .map_err(|e| format!("Cannot record with {program} (package pipewire-audio): {e}"))?;
        let recorder = Self {
            stopper: Stopper {
                group: group.clone(),
                cancelled: Arc::new(AtomicBool::new(false)),
            },
            attended: Arc::new(Mutex::new(Instant::now())),
        };
        let cancelled = Arc::clone(&recorder.stopper.cancelled);
        let (over, watched) = channel::<()>();
        let overdue = recorder.watch(limits, watched);
        let mut stdout = child.stdout.take();
        std::thread::spawn(move || {
            let read = stdout
                .as_mut()
                .map(|pipe| read_sound(pipe, limits.samples, &cancelled, &tell));
            // Closing the pipe and the group closes the microphone, whatever ended the loop.
            drop(stdout);
            group.stop(GRACE);
            let _ = group.wait(&mut child);
            drop(over);
            if !cancelled.load(Ordering::Acquire) {
                let (bytes, full) = read.unwrap_or_default();
                let mut samples = decode(&bytes);
                samples.truncate(limits.samples);
                tell(Captured::Done {
                    samples: samples.into(),
                    full: full || overdue.load(Ordering::Acquire),
                });
            }
        });
        Ok(recorder)
    }

    /// Closes the microphone when a limit of time passes, on a thread of its own, until `over`
    /// disconnects. Returns whether that happened.
    fn watch(&self, limits: Limits, over: Receiver<()>) -> Arc<AtomicBool> {
        let overdue = Arc::new(AtomicBool::new(false));
        let (flag, group) = (Arc::clone(&overdue), self.stopper.group.clone());
        let attended = Arc::clone(&self.attended);
        let opened = Instant::now();
        std::thread::spawn(move || {
            loop {
                let seen = *attended.lock().unwrap_or_else(PoisonError::into_inner);
                let left = limits
                    .open
                    .saturating_sub(opened.elapsed())
                    .min(limits.unattended.saturating_sub(seen.elapsed()));
                if left.is_zero() {
                    flag.store(true, Ordering::Release);
                    group.stop(Duration::ZERO);
                    return;
                }
                if over.recv_timeout(left) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        overdue
    }

    /// Whoever watches the key is still there to see it go up.
    pub fn still_held(&self) {
        *self.attended.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// What closes it from another thread.
    #[must_use]
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    /// Closes the microphone; [`Captured::Done`] follows with what it had sent.
    pub fn finish(&self) {
        self.stopper.finish();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stopper.discard();
    }
}

/// Reads until the end, `most` samples or `cancelled`. Returns the bytes, and whether `most`
/// ended it.
fn read_sound(
    pipe: &mut impl std::io::Read,
    most: usize,
    cancelled: &AtomicBool,
    tell: &impl Fn(Captured),
) -> (Sound<u8>, bool) {
    let mut bytes = Sound::with_capacity(most * 2 + CHUNK);
    let mut buffer = [0_u8; CHUNK];
    let mut full = false;
    while !full {
        let read = match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let from = bytes.len() / 2;
        bytes.extend(buffer.get(..read).unwrap_or_default());
        let new = Sound::from(decode(bytes.get(from * 2..).unwrap_or_default()));
        if !new.is_empty() {
            tell(Captured::Chunk {
                level: level(&new),
                dead: is_dead(&new),
            });
        }
        full = bytes.len() / 2 >= most;
    }
    wipe(&mut buffer);
    (bytes, full)
}

/// Little-endian bytes as samples; an odd byte at the end is left out.
fn decode(bytes: &[u8]) -> Vec<i16> {
    let (pairs, _) = bytes.as_chunks::<2>();
    pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::group::tests::{eventually, running};
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const WAIT: Duration = Duration::from_secs(10);

    fn limits(samples: usize) -> Limits {
        Limits {
            samples,
            ..Limits::default()
        }
    }

    struct Rig {
        recorder: Recorder,
        captured: Receiver<Captured>,
        pid_file: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.pid_file);
        }
    }

    impl Rig {
        fn new(name: &str, script: &str, samples: usize) -> Result<Self, String> {
            Self::limited(name, script, limits(samples))
        }

        fn limited(name: &str, script: &str, limits: Limits) -> Result<Self, String> {
            let pid_file =
                std::env::temp_dir().join(format!("trellis-rec-{name}-{}", std::process::id()));
            let script = format!("echo $$ > '{}'; {script}", pid_file.display());
            let command = ["/bin/sh".to_owned(), "-c".to_owned(), script];
            let (tx, captured) = channel();
            let recorder = Recorder::start(&command, limits, move |c| {
                let _ = tx.send(c);
            })?;
            Ok(Self {
                recorder,
                captured,
                pid_file,
            })
        }

        fn pid(&self) -> String {
            let mut pid = String::new();
            eventually(|| {
                pid = std::fs::read_to_string(&self.pid_file).unwrap_or_default();
                pid.ends_with('\n')
            });
            pid.trim().to_owned()
        }

        /// The final message, and how many chunks came before it.
        fn done(&self) -> Result<(Sound<i16>, bool, usize), Box<dyn std::error::Error>> {
            let mut chunks = 0;
            loop {
                match self.captured.recv_timeout(WAIT)? {
                    Captured::Chunk { .. } => chunks += 1,
                    Captured::Done { samples, full } => return Ok((samples, full, chunks)),
                }
            }
        }
    }

    #[test]
    fn a_finished_recording_has_every_sample_and_no_process() -> TestResult {
        // An odd split: the first write ends in the middle of a sample.
        let rig = Rig::new(
            "all",
            r"printf '\001\000\002'; sleep 0.1; printf '\000\377\377'; exec sleep 60",
            1000,
        )?;
        let pid = rig.pid();
        assert!(matches!(
            rig.captured.recv_timeout(WAIT)?,
            Captured::Chunk { dead: false, .. }
        ));
        std::thread::sleep(Duration::from_millis(300));
        rig.recorder.finish();
        assert_eq!(*rig.done()?.0, [1, 2, -1]);
        assert!(!running(&pid), "the microphone is closed by then");
        Ok(())
    }

    #[test]
    fn the_limit_ends_it() -> TestResult {
        let started = Instant::now();
        let rig = Rig::new("limit", "exec cat /dev/zero", 5000)?;
        let (samples, full, chunks) = rig.done()?;
        assert!(
            started.elapsed() < Limits::default().unattended,
            "not by the clock"
        );
        assert_eq!((samples.len(), full), (5000, true));
        assert!(chunks > 0 && is_dead(&samples));
        assert!(!running(&rig.pid()));
        Ok(())
    }

    #[test]
    fn dropping_it_closes_the_microphone_and_says_nothing() -> TestResult {
        let mut rig = Rig::new("drop", "trap '' TERM; while :; do sleep 0.02; done", 1000)?;
        let pid = rig.pid();
        let other = Recorder::start(&["/bin/true".to_owned()], limits(1), |_| {})?;
        drop(std::mem::replace(&mut rig.recorder, other));
        assert!(eventually(|| !running(&pid)));
        assert!(
            rig.captured
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        assert!(Recorder::start(&["/nonexistent/rec".to_owned()], limits(1), |_| {}).is_err());
        assert!(Recorder::start(&[], limits(1), |_| {}).is_err());
        Ok(())
    }

    #[test]
    fn the_clock_ends_one_that_sends_nothing() -> TestResult {
        // Deaf to SIGTERM, too.
        let script = "trap '' TERM; while :; do sleep 0.02; done";
        let open = Duration::from_millis(300);
        let rig = Rig::limited(
            "clock",
            script,
            Limits {
                open,
                ..limits(1000)
            },
        )?;
        let (pid, started) = (rig.pid(), Instant::now());
        assert!(running(&pid));
        let (samples, full, _) = rig.done()?;
        assert!(full && samples.is_empty() && !running(&pid));
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn it_ends_when_nobody_watches_the_key_any_more() -> TestResult {
        let unattended = Duration::from_millis(400);
        let limits = Limits {
            unattended,
            ..limits(1000)
        };
        let rig = Rig::limited("unattended", "exec sleep 60", limits)?;
        let pid = rig.pid();
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(80));
            rig.recorder.still_held();
        }
        assert!(running(&pid), "watched twice as long as that");
        assert!(rig.done()?.1);
        assert!(!running(&pid));
        Ok(())
    }
}
