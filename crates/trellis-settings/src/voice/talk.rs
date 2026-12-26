//! Speaking through `trellis-speak`.
//!
//! The program is started when the page opens, so that its model is loaded by the time somebody
//! clicks, and it ends with this window. If a voice is running already (the chat panel's), it
//! passes everything on to that one, so two never talk at once.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use trellis_proto::speech::{MAX_SPEECH_LINE_BYTES, SpeechEvent, SpeechRequest, encode, parse};

/// Something that speaks.
pub trait Speaker {
    /// Gets ready, so that the first sound comes sooner.
    ///
    /// # Errors
    /// A sentence for the user.
    fn prepare(&mut self) -> Result<(), String>;
    /// Hands `request` over.
    ///
    /// # Errors
    /// A sentence for the user.
    fn send(&mut self, request: &SpeechRequest) -> Result<(), String>;
    /// What it has said about it since, one at a time.
    fn hear(&mut self) -> Option<SpeechEvent>;
}

/// Called when there is something to look at; it draws the window again.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
struct Running {
    stdin: ChildStdin,
    events: Receiver<SpeechEvent>,
    ended: bool,
}

/// The `trellis-speak` program.
pub struct Program {
    path: PathBuf,
    wake: Wake,
    running: Option<Running>,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("path", &self.path)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

impl Program {
    /// The program at `path`, not started yet.
    #[must_use]
    pub const fn new(path: PathBuf, wake: Wake) -> Self {
        Self {
            path,
            wake,
            running: None,
        }
    }

    fn start(&self) -> Result<Running, String> {
        let fail = |e: &dyn std::fmt::Display| {
            format!(
                "The voice program ({}) does not start: {e}.",
                self.path.display()
            )
        };
        let mut child = Command::new(&self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| fail(&e))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(fail(&"no pipes"));
        };
        let (tx, events) = channel();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let most = u64::try_from(MAX_SPEECH_LINE_BYTES).unwrap_or(u64::MAX);
            loop {
                let mut line = String::new();
                match stdout.by_ref().take(most).read_line(&mut line) {
                    Ok(read) if read > 0 => {}
                    _ => break,
                }
                if let Some(event) = parse(&line) {
                    let _ = tx.send(event);
                    wake();
                }
            }
            drop(tx);
            let _ = child.wait();
            wake();
        });
        Ok(Running {
            stdin,
            events,
            ended: false,
        })
    }
}

impl Speaker for Program {
    fn prepare(&mut self) -> Result<(), String> {
        if self.running.as_ref().is_none_or(|running| running.ended) {
            self.running = Some(self.start()?);
        }
        Ok(())
    }

    fn send(&mut self, request: &SpeechRequest) -> Result<(), String> {
        let line = encode(request);
        if line.len() > MAX_SPEECH_LINE_BYTES {
            return Err("That text is too long to say at once.".to_owned());
        }
        // It may have ended just now, after some idle minutes: then a second try starts it again.
        for _ in 0..2 {
            self.prepare()?;
            if let Some(running) = &mut self.running
                && running.stdin.write_all(line.as_bytes()).is_ok()
            {
                return Ok(());
            }
            self.running = None;
        }
        Err("The voice program ended at once.".to_owned())
    }

    fn hear(&mut self) -> Option<SpeechEvent> {
        use std::sync::mpsc::TryRecvError;
        let running = self.running.as_mut()?;
        match running.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Disconnected) => {
                running.ended = true;
                None
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    fn wait(speaker: &mut Program) -> Option<SpeechEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(event) = speaker.hear() {
                return Some(event);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    #[test]
    fn it_talks_to_the_program_and_starts_it_again() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("ts-talk-{}", std::process::id()));
        // Answers one request and ends, like a voice that was idle too long.
        std::fs::write(
            &path,
            "#!/bin/sh\nread -r line\ncase \"$line\" in *end_sample*) ;; *) exit 0 ;; esac\n\
             echo '{\"event\":\"sample_ended\",\"id\":9}'\n",
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        let mut speaker = Program::new(path.clone(), Arc::new(|| {}));
        assert_eq!(speaker.hear(), None);
        for _ in 0..2 {
            speaker.send(&SpeechRequest::EndSample)?;
            assert_eq!(wait(&mut speaker), Some(SpeechEvent::SampleEnded { id: 9 }));
            let deadline = Instant::now() + Duration::from_secs(10);
            while speaker.running.as_ref().is_some_and(|r| !r.ended) {
                assert!(speaker.hear().is_none() && Instant::now() < deadline);
            }
        }
        std::fs::remove_file(&path)?;
        let why = speaker
            .send(&SpeechRequest::EndSample)
            .err()
            .unwrap_or_default();
        assert!(why.contains("does not start"), "{why}");
        let long = SpeechRequest::Say {
            text: "x".repeat(MAX_SPEECH_LINE_BYTES),
            announcement: false,
        };
        assert!(speaker.send(&long).is_err_and(|e| e.contains("too long")));
        Ok(())
    }
}
