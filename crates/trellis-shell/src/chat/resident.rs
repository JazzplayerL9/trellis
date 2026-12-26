//! Keeping `trellis-speak` running while the panel is in use.
//!
//! The process is started when the panel opens, so its model is usually loaded before the first
//! reply, and again whenever it is needed and not there: it ends by itself after a few idle
//! minutes. Closing its stdin ends it at once, so it cannot outlive the panel.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use trellis_proto::speech::{MAX_SPEECH_LINE_BYTES, SpeechEvent, SpeechRequest, encode, parse};

/// Overrides the `trellis-speak` program (tests, development).
pub const SPEAK_COMMAND_ENV: &str = "TRELLIS_SPEAK_CMD";

/// What the voice tells the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceNews {
    /// It cannot speak; a sentence for the user.
    Problem(String),
    /// Everything it was given has been heard.
    Silent,
}

/// Takes news. Called from another thread.
pub type Report = Arc<dyn Fn(VoiceNews) + Send + Sync>;

/// A running voice process.
#[derive(Debug)]
struct Running {
    stdin: ChildStdin,
    /// Cleared when its stdout ends.
    alive: Arc<AtomicBool>,
    /// Asked to speak since the last stop.
    busy: bool,
    /// Until when that can last. The voice says when it is done, but not one that passes the
    /// requests on to another.
    until: Instant,
}

/// The resident voice; starts its process on demand.
pub struct Resident {
    program: PathBuf,
    report: Report,
    running: Option<Running>,
}

impl std::fmt::Debug for Resident {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resident")
            .field("program", &self.program)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

impl Resident {
    /// A voice that will run `program`; nothing is started yet.
    #[must_use]
    pub fn new(program: PathBuf, report: Report) -> Self {
        Self {
            program,
            report,
            running: None,
        }
    }

    /// Starts the process if it is not running, so that its model is loaded when needed.
    ///
    /// # Errors
    /// A sentence if it cannot be started.
    pub fn prepare(&mut self) -> Result<(), String> {
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.alive.load(Ordering::Acquire))
        {
            return Ok(());
        }
        let fail = |e: &dyn std::fmt::Display| {
            format!("Cannot speak with {}: {e}", self.program.display())
        };
        let mut child = Command::new(&self.program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| fail(&e))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(fail(&"no pipes"));
        };
        let alive = Arc::new(AtomicBool::new(true));
        let (flag, report) = (Arc::clone(&alive), Arc::clone(&self.report));
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let most = u64::try_from(MAX_SPEECH_LINE_BYTES).unwrap_or(u64::MAX);
            loop {
                let mut line = String::new();
                match stdout.by_ref().take(most).read_line(&mut line) {
                    Ok(read) if read > 0 => {}
                    _ => break,
                }
                match parse(&line) {
                    Some(SpeechEvent::Failed { message }) => report(VoiceNews::Problem(message)),
                    Some(SpeechEvent::Silent) => report(VoiceNews::Silent),
                    // The panel asks for no samples; the settings window does.
                    Some(SpeechEvent::Ready | SpeechEvent::SampleEnded { .. }) | None => {}
                }
            }
            flag.store(false, Ordering::Release);
            let _ = child.wait();
        });
        self.running = Some(Running {
            stdin,
            alive,
            busy: false,
            until: Instant::now(),
        });
        Ok(())
    }

    /// Speaks `text` after what it was given before.
    ///
    /// # Errors
    /// A sentence if the voice cannot be started.
    pub fn say(&mut self, text: &str) -> Result<(), String> {
        let line = encode(&SpeechRequest::Say {
            text: text.to_owned(),
            announcement: false,
        });
        // It may have ended, idle, just now: then a second try starts a new one.
        let mut last = String::new();
        for _ in 0..2 {
            self.prepare()?;
            if let Some(running) = &mut self.running {
                match running.stdin.write_all(line.as_bytes()) {
                    Ok(()) => {
                        running.busy = true;
                        let now = Instant::now();
                        running.until = running.until.max(now) + time_to_say(text);
                        return Ok(());
                    }
                    Err(e) => last = e.to_string(),
                }
            }
            self.running = None;
        }
        Err(format!(
            "Cannot speak with {}: {last}",
            self.program.display()
        ))
    }

    /// The voice says that everything has been heard.
    pub fn silent(&mut self) {
        if let Some(running) = &mut self.running {
            running.busy = false;
            running.until = Instant::now();
        }
    }

    /// Until when it speaks at most; `None` if it does not.
    #[must_use]
    pub fn speaks_until(&self) -> Option<Instant> {
        self.running
            .as_ref()
            .filter(|r| r.busy && r.alive.load(Ordering::Acquire) && r.until > Instant::now())
            .map(|r| r.until)
    }

    /// Falls silent at once; the process stays.
    pub fn stop(&mut self) {
        if let Some(running) = self.running.as_mut().filter(|r| r.busy) {
            running.busy = false;
            running.until = Instant::now();
            let line = encode(&SpeechRequest::Stop);
            if running.stdin.write_all(line.as_bytes()).is_err() {
                self.running = None;
            }
        }
    }
}

/// How long speaking `text` can take: slow speech, and a model that is still loading.
pub(super) fn time_to_say(text: &str) -> Duration {
    let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    Duration::from_millis(100).saturating_mul(chars) + Duration::from_secs(3)
}

#[cfg(test)]
mod tests {
    use super::super::group::tests::{eventually, running};
    use super::*;
    use std::sync::mpsc;
    use trellis_test_support::install_executable;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Fake {
        dir: PathBuf,
        voice: Resident,
        problems: mpsc::Receiver<VoiceNews>,
    }

    impl Fake {
        /// A voice whose process notes its pid, then runs `script` in its scratch folder.
        fn new(name: &str, script: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let dir =
                std::env::temp_dir().join(format!("trellis-res-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            let program = dir.join("speak");
            let text = format!(
                "#!/bin/sh\ncd '{}'\necho $$ >> pids\n{script}\n",
                dir.display()
            );
            install_executable(&program, text.as_bytes())?;
            let (tx, problems) = mpsc::channel();
            let report: Report = Arc::new(move |why| {
                let _ = tx.send(why);
            });
            Ok(Self {
                voice: Resident::new(program, report),
                dir,
                problems,
            })
        }

        fn lines(&self, file: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.dir.join(file)).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn one_process_takes_every_sentence_and_ends_with_the_panel() -> TestResult {
        let mut fake = Fake::new("one", "exec 3>&1; exec cat >> asked")?;
        fake.voice.stop();
        fake.voice.prepare()?;
        fake.voice.prepare()?;
        fake.voice.say("One.")?;
        fake.voice.say("Two.")?;
        fake.voice.stop();
        fake.voice.stop();
        assert!(eventually(|| fake.lines("asked").len() == 3));
        assert_eq!(
            fake.lines("asked"),
            [
                "{\"do\":\"say\",\"text\":\"One.\"}",
                "{\"do\":\"say\",\"text\":\"Two.\"}",
                "{\"do\":\"stop\"}"
            ],
            "only one stop, and only after speech"
        );
        let pids = fake.lines("pids");
        assert_eq!(pids.len(), 1);
        assert!(running(&pids.concat()));
        fake.voice.running = None;
        assert!(eventually(|| !running(&pids.concat())));
        Ok(())
    }

    #[test]
    fn a_voice_that_ended_idle_is_started_again() -> TestResult {
        let mut fake = Fake::new("again", "head -n 1 >> asked")?;
        fake.voice.say("One.")?;
        let gone = |f: &Fake| {
            f.voice
                .running
                .as_ref()
                .is_some_and(|r| !r.alive.load(Ordering::Acquire))
        };
        assert!(eventually(|| gone(&fake)));
        fake.voice.say("Two.")?;
        assert!(eventually(|| fake.lines("asked").len() == 2));
        assert_eq!(fake.lines("pids").len(), 2);
        Ok(())
    }

    #[test]
    fn it_is_known_whether_the_voice_speaks() -> TestResult {
        let mut fake = Fake::new(
            "busy",
            "while read -r line; do echo '{\"event\":\"silent\"}'; done",
        )?;
        assert_eq!(fake.voice.speaks_until(), None);
        fake.voice.say("One.")?;
        let one = fake.voice.speaks_until().ok_or("it speaks")?;
        fake.voice.say("Two.")?;
        assert!(fake.voice.speaks_until().is_some_and(|two| two > one));
        let news = fake
            .problems
            .recv_timeout(std::time::Duration::from_secs(10))?;
        assert_eq!(news, VoiceNews::Silent);
        fake.voice.silent();
        assert_eq!(fake.voice.speaks_until(), None);
        fake.voice.say("Three.")?;
        fake.voice.stop();
        assert_eq!(fake.voice.speaks_until(), None);
        Ok(())
    }

    #[test]
    fn problems_are_passed_on() -> TestResult {
        let mut fake = Fake::new(
            "bad",
            "echo '{\"event\":\"ready\"}'; echo junk\n\
             echo '{\"event\":\"failed\",\"message\":\"no model\"}'",
        )?;
        fake.voice.prepare()?;
        let why = fake
            .problems
            .recv_timeout(std::time::Duration::from_secs(10))?;
        assert_eq!(why, VoiceNews::Problem("no model".to_owned()));
        let mut missing = Resident::new("/nonexistent/speak".into(), Arc::new(|_| {}));
        assert!(
            missing
                .say("x")
                .is_err_and(|e| e.contains("/nonexistent/speak"))
        );
        Ok(())
    }
}
