//! Recording from the microphone, only while the user is talking.
//!
//! `pw-record` writes raw samples to a pipe; they are kept in memory and never touch the disk.
//! The microphone is open exactly as long as that process lives, and it is the leader of its
//! own process group, so it can always be ended ([`Group`]).
//!
//! # Research
//! `pw-cat(1)` and its source (`PipeWire` 1.6, MIT): `-` with `--raw` writes to stdout, SIGTERM
//! ends it cleanly, no `--target` means the default source, and `--latency` sets how much is
//! delivered at once. Without any source it connects and waits, so silence on the pipe, not an
//! exit, is how a missing microphone shows.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::super::group::Group;
use super::audio::{RATE, is_dead, level};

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
        samples: Vec<i16>,
        /// It was ended by the time limit, not by the user.
        full: bool,
    },
}

/// The command that records from the default microphone.
#[must_use]
pub fn default_command() -> Vec<String> {
    [
        "pw-record",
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

/// A recording under way. Dropping it closes the microphone and discards the sound.
#[derive(Debug)]
pub struct Recorder {
    group: Group,
    cancelled: Arc<AtomicBool>,
}

impl Recorder {
    /// Starts `command`, which writes samples to its stdout, for at most `limit` samples.
    ///
    /// # Errors
    /// A sentence if it cannot be started.
    pub fn start(
        command: &[String],
        limit: usize,
        tell: impl Fn(Captured) + Send + 'static,
    ) -> Result<Self, String> {
        let (program, args) = command.split_first().ok_or("No recorder is set.")?;
        let mut process = Command::new(program);
        process
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (group, mut child) = Group::spawn(&mut process)
            .map_err(|e| format!("Cannot record with {program} (package pipewire-audio): {e}"))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let recorder = Self {
            group: group.clone(),
            cancelled: Arc::clone(&cancelled),
        };
        let mut stdout = child.stdout.take();
        std::thread::spawn(move || {
            let mut bytes: Vec<u8> = Vec::new();
            let mut buffer = [0_u8; CHUNK];
            let mut full = false;
            while let Some(pipe) = &mut stdout {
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
                let new = decode(bytes.get(from * 2..).unwrap_or_default());
                if !new.is_empty() {
                    tell(Captured::Chunk {
                        level: level(&new),
                        dead: is_dead(&new),
                    });
                }
                if bytes.len() / 2 >= limit {
                    full = true;
                    break;
                }
            }
            // Closing the pipe and the group closes the microphone, whatever ended the loop.
            drop(stdout);
            group.stop(GRACE);
            let _ = group.wait(&mut child);
            if !cancelled.load(Ordering::Acquire) {
                let mut samples = decode(&bytes);
                samples.truncate(limit);
                tell(Captured::Done { samples, full });
            }
        });
        Ok(recorder)
    }

    /// Closes the microphone; [`Captured::Done`] follows with what it had sent.
    pub fn finish(&self) {
        self.group.stop(GRACE);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.group.stop(Duration::ZERO);
    }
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
    use std::sync::mpsc::{Receiver, channel};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const WAIT: Duration = Duration::from_secs(10);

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
        fn new(name: &str, script: &str, limit: usize) -> Result<Self, String> {
            let pid_file =
                std::env::temp_dir().join(format!("trellis-rec-{name}-{}", std::process::id()));
            let script = format!("echo $$ > '{}'; {script}", pid_file.display());
            let command = ["/bin/sh".to_owned(), "-c".to_owned(), script];
            let (tx, captured) = channel();
            let recorder = Recorder::start(&command, limit, move |c| {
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
        fn done(&self) -> Result<(Vec<i16>, bool, usize), Box<dyn std::error::Error>> {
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
        assert_eq!(rig.done()?.0, [1, 2, -1]);
        assert!(!running(&pid), "the microphone is closed by then");
        Ok(())
    }

    #[test]
    fn the_limit_ends_it() -> TestResult {
        let rig = Rig::new("limit", "exec cat /dev/zero", 5000)?;
        let (samples, full, chunks) = rig.done()?;
        assert_eq!((samples.len(), full), (5000, true));
        assert!(chunks > 0 && is_dead(&samples));
        assert!(!running(&rig.pid()));
        Ok(())
    }

    #[test]
    fn dropping_it_closes_the_microphone_and_says_nothing() -> TestResult {
        let mut rig = Rig::new("drop", "trap '' TERM; while :; do sleep 0.02; done", 1000)?;
        let pid = rig.pid();
        let other = Recorder::start(&["/bin/true".to_owned()], 1, |_| {})?;
        drop(std::mem::replace(&mut rig.recorder, other));
        assert!(eventually(|| !running(&pid)));
        assert!(
            rig.captured
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        assert!(Recorder::start(&["/nonexistent/rec".to_owned()], 1, |_| {}).is_err());
        assert!(Recorder::start(&[], 1, |_| {}).is_err());
        Ok(())
    }
}
