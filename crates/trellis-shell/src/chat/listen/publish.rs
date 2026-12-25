//! Telling the desktop that the user is being listened to.
//!
//! For as long as the microphone is open the panel holds a connection to `trellis-supervisor`
//! and publishes [`VoiceState::Listening`]; closing the connection takes it back, so a crash
//! cannot leave the desktop believing it is still true. The microphone is opened only after the
//! supervisor agreed: without it the bar could not show that somebody listens. It refuses during
//! Privacy Blackout and while locked, which is a second check for a panel that has not heard of
//! either yet.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES,
    SupervisorEvent, VoiceState,
};

/// How long the supervisor may take to agree.
const PATIENCE: Duration = Duration::from_secs(2);

/// The connection, once it is made; `Err(())` when it is no longer wanted.
type Slot = Arc<Mutex<Result<Option<UnixStream>, ()>>>;

/// What the supervisor says. Called from another thread; the first is `Ok` if it agrees, and an
/// `Err` with the reason may follow at any time.
pub type Answer = Box<dyn Fn(Result<(), String>) + Send>;

/// "Listening", for as long as this lives.
#[derive(Debug)]
pub struct Listening(Slot);

impl Listening {
    /// Publishes it at `socket`, on another thread.
    #[must_use]
    pub fn publish(socket: PathBuf, answer: Answer) -> Self {
        let slot: Slot = Arc::new(Mutex::new(Ok(None)));
        let shared = Arc::clone(&slot);
        std::thread::spawn(move || {
            let why = match hold(&socket, &shared, &answer) {
                Ok(why) => why,
                Err(err) => {
                    tracing::debug!(error = %err, "the voice state is not published");
                    UNSEEN.to_owned()
                }
            };
            let wanted = shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_ok();
            if wanted {
                answer(Err(why));
            }
        });
        Self(slot)
    }
}

/// Why the microphone stays closed without a supervisor.
const UNSEEN: &str = "Not listening: the bar could not show that the microphone is on (trellis-supervisor does not answer).";

impl Drop for Listening {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(Some(stream)) = std::mem::replace(&mut *slot, Err(())) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Holds the connection until either side ends it. Returns why it cannot be held.
fn hold(
    socket: &std::path::Path,
    slot: &Slot,
    answer: &Answer,
) -> Result<String, Box<dyn std::error::Error>> {
    if let Some(dir) = socket.parent() {
        trellis_proto::runtime_paths::verify_private_dir(dir)?;
    }
    let mut stream = UnixStream::connect(socket)?;
    {
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *slot {
            Ok(place) => *place = Some(stream.try_clone()?),
            Err(()) => return Ok(String::new()),
        }
    }
    stream.set_read_timeout(Some(PATIENCE))?;
    let requests = [
        IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
        IpcRequest::PublishVoiceState(VoiceState::Listening),
    ];
    let mut owed = requests.len();
    for request in requests {
        stream.write_all(encode_frame(&request)?.as_bytes())?;
    }
    let most = u64::try_from(MAX_IPC_FRAME_BYTES)?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.by_ref().take(most).read_line(&mut line)? == 0 {
            return Ok(UNSEEN.to_owned());
        }
        match decode_frame::<SupervisorEvent>(&line)? {
            SupervisorEvent::Response(IpcResponse::Ok) => {
                owed = owed.saturating_sub(1);
                if owed == 0 {
                    reader.get_ref().set_read_timeout(None)?;
                    answer(Ok(()));
                }
            }
            SupervisorEvent::Response(IpcResponse::Error { code, .. }) => {
                return Ok(match code.as_str() {
                    "privacy_blackout" => "Not listening: Privacy Blackout is on.".to_owned(),
                    "session_locked" => "Not listening: the session is locked.".to_owned(),
                    _ => format!("Not listening: the bar could not show it ({code})."),
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc::{Receiver, channel};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const WAIT: Duration = Duration::from_secs(10);

    fn publish(socket: PathBuf) -> (Listening, Receiver<Result<(), String>>) {
        let (tx, rx) = channel();
        let answer = Box::new(move |said| {
            let _ = tx.send(said);
        });
        (Listening::publish(socket, answer), rx)
    }

    #[test]
    fn it_is_published_while_held_and_every_answer_is_passed_on() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-publish-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket)?;
        let say = |peer: &mut UnixStream, response| -> TestResult {
            let frame = encode_frame(&SupervisorEvent::Response(response))?;
            Ok(peer.write_all(frame.as_bytes())?)
        };

        let (held, said) = publish(socket.clone());
        let (mut peer, _) = listener.accept()?;
        peer.set_read_timeout(Some(WAIT))?;
        let mut reader = BufReader::new(peer.try_clone()?);
        let mut lines = String::new();
        reader.read_line(&mut lines)?;
        assert!(lines.contains("\"shell\""), "{lines}");
        lines.clear();
        reader.read_line(&mut lines)?;
        assert_eq!(
            decode_frame::<IpcRequest>(&lines)?,
            IpcRequest::PublishVoiceState(VoiceState::Listening)
        );
        say(&mut peer, IpcResponse::Ok)?;
        let early = said.recv_timeout(Duration::from_millis(100));
        assert!(early.is_err(), "that was only the greeting");
        say(&mut peer, IpcResponse::Ok)?;
        assert_eq!(said.recv_timeout(WAIT)?, Ok(()));
        drop(held);
        lines.clear();
        assert_eq!(reader.read_line(&mut lines)?, 0, "closed");
        let after = said.recv_timeout(Duration::from_millis(100));
        assert!(after.is_err(), "nobody wants to know any more");

        // Refused, gone after it agreed, and never there.
        for (code, word) in [
            ("privacy_blackout", "Blackout"),
            ("role_mismatch", "role_mismatch"),
        ] {
            let (_held, said) = publish(socket.clone());
            let (mut peer, _) = listener.accept()?;
            let (code, message) = (code.to_owned(), String::new());
            say(&mut peer, IpcResponse::Error { code, message })?;
            assert!(
                said.recv_timeout(WAIT)?
                    .is_err_and(|why| why.contains(word))
            );
        }
        let (_held, said) = publish(socket);
        let (mut peer, _) = listener.accept()?;
        say(&mut peer, IpcResponse::Ok)?;
        say(&mut peer, IpcResponse::Ok)?;
        assert_eq!(said.recv_timeout(WAIT)?, Ok(()));
        drop(peer);
        assert!(said.recv_timeout(WAIT)?.is_err());
        std::fs::remove_dir_all(&dir)?;
        let (_held, said) = publish(dir.join("s"));
        assert!(
            said.recv_timeout(WAIT)?
                .is_err_and(|why| why.contains("supervisor"))
        );
        Ok(())
    }
}
