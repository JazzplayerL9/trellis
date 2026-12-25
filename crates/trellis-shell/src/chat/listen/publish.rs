//! Telling the desktop that the user is being listened to.
//!
//! While a recording runs the panel holds a connection to `trellis-supervisor` and publishes
//! [`VoiceState::Listening`]; closing the connection takes it back, so a crash cannot leave the
//! desktop believing it is still true. The supervisor refuses during Privacy Blackout and while
//! locked, which is a second check for a panel that has not heard of either yet.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES,
    SupervisorEvent, VoiceState,
};

/// The connection, once it is made; `Err(())` when it is no longer wanted.
type Slot = Arc<Mutex<Result<Option<UnixStream>, ()>>>;

/// "Listening", for as long as this lives.
#[derive(Debug)]
pub struct Listening(Slot);

impl Listening {
    /// Publishes it at `socket`, on another thread. `refused` is called if Privacy Blackout is
    /// on or the session is locked. Without a supervisor nothing happens.
    pub fn publish(socket: PathBuf, refused: impl Fn() + Send + 'static) -> Self {
        let slot: Slot = Arc::new(Mutex::new(Ok(None)));
        let shared = Arc::clone(&slot);
        std::thread::spawn(move || {
            if let Err(err) = hold(&socket, &shared, &refused) {
                tracing::debug!(error = %err, "the voice state was not published");
            }
        });
        Self(slot)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(Some(stream)) = std::mem::replace(&mut *slot, Err(())) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn hold(
    socket: &std::path::Path,
    slot: &Slot,
    refused: &impl Fn(),
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(dir) = socket.parent() {
        trellis_proto::runtime_paths::verify_private_dir(dir)?;
    }
    let mut stream = UnixStream::connect(socket)?;
    {
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *slot {
            Ok(place) => *place = Some(stream.try_clone()?),
            Err(()) => return Ok(()),
        }
    }
    for request in [
        IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        },
        IpcRequest::PublishVoiceState(VoiceState::Listening),
    ] {
        stream.write_all(encode_frame(&request)?.as_bytes())?;
    }
    let most = u64::try_from(MAX_IPC_FRAME_BYTES)?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.by_ref().take(most).read_line(&mut line)? == 0 {
            return Ok(());
        }
        match decode_frame::<SupervisorEvent>(&line) {
            Ok(SupervisorEvent::Response(IpcResponse::Error { code, .. }))
                if code == "privacy_blackout" || code == "session_locked" =>
            {
                refused();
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
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn it_is_published_while_held_and_a_refusal_is_reported()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-publish-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket)?;
        let (tx, rx) = channel();
        let held = Listening::publish(socket, move || {
            let _ = tx.send(());
        });
        let (mut peer, _) = listener.accept()?;
        peer.set_read_timeout(Some(Duration::from_secs(10)))?;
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
        peer.write_all(encode_frame(&SupervisorEvent::Response(IpcResponse::Ok))?.as_bytes())?;
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        let no = SupervisorEvent::Response(IpcResponse::Error {
            code: "privacy_blackout".to_owned(),
            message: String::new(),
        });
        peer.write_all(encode_frame(&no)?.as_bytes())?;
        rx.recv_timeout(Duration::from_secs(10))?;
        drop(held);
        lines.clear();
        assert_eq!(reader.read_line(&mut lines)?, 0, "closed");
        std::fs::remove_dir_all(&dir)?;
        // Nobody there: nothing to do, nothing to wait for.
        drop(Listening::publish(dir.join("s"), || {}));
        Ok(())
    }
}
