//! One voice for the whole session.
//!
//! The chat panel and `trellis-say` may both want to speak. If each had a voice of its own they
//! would talk over each other and load the model twice. So the first `trellis-speak` becomes *the*
//! voice (it holds a lock file and listens on a socket) and any later one passes its requests on
//! to it. If the voice ends, idle, a later one takes over with its next request.
//!
//! A program that has a [`Relay`] hears back from the voice, which is how it learns that a sample
//! is over.
//!
//! Both files are in the user's private runtime folder and readable by the user only.
//!
//! # Research
//! The lock decides, not the socket file, as in the chat panel's own single instance
//! (`trellis_shell::chat::control`): a crash leaves the file behind.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use trellis_proto::speech::{MAX_SPEECH_LINE_BYTES, SpeechEvent, SpeechRequest, encode, parse};

/// How long an answer waits for its reader.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(100);

/// How long a request waits for a voice that is just starting or ending.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);

fn socket_path(dir: &Path) -> PathBuf {
    dir.join("trellis-speak.sock")
}

/// Being the session's voice. Dropping it lets another take over.
#[derive(Debug)]
pub struct Ownership {
    socket: UnixDatagram,
    path: PathBuf,
    /// Held as long as this is the voice.
    _lock: File,
}

impl Ownership {
    /// Becomes the voice of `dir`; `None` if there is one already.
    ///
    /// # Errors
    /// The I/O error if the lock or the socket cannot be made.
    pub fn claim(dir: &Path) -> io::Result<Option<Self>> {
        let path = socket_path(dir);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(err)) => return Err(err),
        }
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        let socket = UnixDatagram::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Some(Self {
            socket,
            path,
            _lock: lock,
        }))
    }

    /// Calls `take` for each request others pass on, on a thread of its own, with what to answer
    /// to its sender. Nobody hears that answer unless the sender is a [`Relay`].
    ///
    /// # Errors
    /// The I/O error if the socket cannot be shared with the thread.
    pub fn listen(
        &self,
        take: impl Fn(SpeechRequest, Arc<dyn Fn(&SpeechEvent) + Send + Sync>) + Send + 'static,
    ) -> io::Result<()> {
        let socket = Arc::new(self.socket.try_clone()?);
        // A program that does not read its answers must not hold up the voice.
        socket.set_write_timeout(Some(ANSWER_TIMEOUT))?;
        std::thread::spawn(move || {
            let mut buffer = vec![0_u8; MAX_SPEECH_LINE_BYTES + 1];
            loop {
                match socket.recv_from(&mut buffer) {
                    Ok((len, from)) => {
                        let line = String::from_utf8_lossy(buffer.get(..len).unwrap_or_default());
                        if let Some(request) = parse(&line) {
                            let (socket, to) = (Arc::clone(&socket), from.as_pathname());
                            let to = to.map(Path::to_owned);
                            take(
                                request,
                                Arc::new(move |event| {
                                    if let Some(to) = &to {
                                        let _ = socket.send_to(encode(event).as_bytes(), to);
                                    }
                                }),
                            );
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        });
        Ok(())
    }
}

impl Drop for Ownership {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What became of a request.
#[derive(Debug)]
pub enum Passed {
    /// The session's voice has it.
    On,
    /// There is no voice any more: this process is it now, and has to see to the request.
    TakeOver(Ownership),
}

/// Passes `request` to the voice of `dir`, or becomes the voice.
///
/// # Errors
/// The I/O error if neither works.
pub fn pass_on(dir: &Path, request: &SpeechRequest) -> io::Result<Passed> {
    pass(&UnixDatagram::unbound()?, dir, request)
}

/// Passes requests on like [`pass_on`], and hears what the voice answers.
#[derive(Debug)]
pub struct Relay {
    socket: UnixDatagram,
    dir: PathBuf,
    path: PathBuf,
}

impl Relay {
    /// Calls `hear` for each answer from the voice of `dir`, on a thread of its own.
    ///
    /// # Errors
    /// The I/O error if the socket cannot be made.
    pub fn new(dir: &Path, hear: impl Fn(SpeechEvent) + Send + 'static) -> io::Result<Self> {
        let path = dir.join(format!("trellis-speak-{}.sock", std::process::id()));
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        let relay = Self {
            socket: UnixDatagram::bind(&path)?,
            dir: dir.to_owned(),
            path,
        };
        std::fs::set_permissions(&relay.path, std::fs::Permissions::from_mode(0o600))?;
        let socket = relay.socket.try_clone()?;
        std::thread::spawn(move || {
            let mut buffer = vec![0_u8; MAX_SPEECH_LINE_BYTES + 1];
            loop {
                match socket.recv(&mut buffer) {
                    Ok(len) => {
                        let line = String::from_utf8_lossy(buffer.get(..len).unwrap_or_default());
                        if let Some(event) = parse(&line) {
                            hear(event);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        });
        Ok(relay)
    }

    /// Passes `request` to the voice, or becomes the voice.
    ///
    /// # Errors
    /// The I/O error if neither works.
    pub fn send(&self, request: &SpeechRequest) -> io::Result<Passed> {
        pass(&self.socket, &self.dir, request)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn pass(socket: &UnixDatagram, dir: &Path, request: &SpeechRequest) -> io::Result<Passed> {
    let line = encode(request);
    socket.set_write_timeout(Some(HANDOVER_TIMEOUT))?;
    let deadline = Instant::now() + HANDOVER_TIMEOUT;
    loop {
        let Err(err) = socket.send_to(line.as_bytes(), socket_path(dir)) else {
            return Ok(Passed::On);
        };
        if let Some(own) = Ownership::claim(dir)? {
            return Ok(Passed::TakeOver(own));
        }
        // Someone holds the lock and has not bound the socket yet, or not let go of the lock.
        if Instant::now() >= deadline {
            return Err(err);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-share-{name}-{}", std::process::id()));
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

    fn say(text: &str) -> SpeechRequest {
        SpeechRequest::Say {
            text: text.into(),
            announcement: true,
        }
    }

    #[test]
    fn there_is_one_voice_and_it_gets_the_others_requests() -> TestResult {
        let dir = Dir::new("one")?;
        let own = Ownership::claim(&dir.0)?.ok_or("nobody else speaks")?;
        assert!(Ownership::claim(&dir.0)?.is_none());
        let mode = std::fs::metadata(socket_path(&dir.0))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let (tx, rx) = mpsc::channel();
        own.listen(move |request, answer| {
            answer(&SpeechEvent::SampleEnded { id: 1 });
            let _ = tx.send(request);
        })?;
        UnixDatagram::unbound()?.send_to(b"junk", socket_path(&dir.0))?;
        assert!(matches!(pass_on(&dir.0, &say("Hi."))?, Passed::On));
        assert!(matches!(pass_on(&dir.0, &SpeechRequest::Stop)?, Passed::On));
        let next = || rx.recv_timeout(Duration::from_secs(10));
        assert_eq!((next()?, next()?), (say("Hi."), SpeechRequest::Stop));

        let (tell, told) = mpsc::channel();
        let relay = Relay::new(&dir.0, move |event| {
            let _ = tell.send(event);
        })?;
        let answers = relay.path.clone();
        assert_eq!(
            std::fs::metadata(&answers)?.permissions().mode() & 0o777,
            0o600
        );
        assert!(matches!(relay.send(&SpeechRequest::EndSample)?, Passed::On));
        assert_eq!(next()?, SpeechRequest::EndSample);
        let answer = told.recv_timeout(Duration::from_secs(10))?;
        assert_eq!(answer, SpeechEvent::SampleEnded { id: 1 });
        drop(relay);
        assert!(!answers.exists());
        Ok(())
    }

    #[test]
    fn a_later_one_takes_over_when_the_voice_has_gone() -> TestResult {
        let dir = Dir::new("over")?;
        // A crash leaves the socket file but no lock.
        drop(UnixDatagram::bind(socket_path(&dir.0))?);
        let Passed::TakeOver(own) = pass_on(&dir.0, &say("Hi."))? else {
            return Err("nobody was there to take it".into());
        };
        assert!(matches!(pass_on(&dir.0, &say("More."))?, Passed::On));
        drop(own);
        assert!(!socket_path(&dir.0).exists());
        // A program that another test is starting holds a copy of the lock until its `exec`,
        // which is also why `pass_on` tries for a while.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Ownership::claim(&dir.0)?.is_none() {
            assert!(Instant::now() < deadline, "the lock was never let go");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pass_on(Path::new("/nonexistent"), &say("x")).is_err());
        Ok(())
    }
}
