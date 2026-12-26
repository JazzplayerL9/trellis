//! Telling the bar what the chat does while its window is closed
//! ([`trellis_proto::chat_presence`]).
//!
//! A thread holds one connection to `trellis-supervisor`, made when there is first something to
//! tell; the supervisor takes everything back when it ends, so a crash leaves no mark behind.
//! Only the newest state counts. One that did not arrive (no supervisor, or one that is locked)
//! is tried again until it does or there is nothing more to tell.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use rustix::process::{DumpableBehavior, dumpable_behavior};
use trellis_proto::chat_presence::ChatPresence;
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES,
    SupervisorEvent,
};

/// How long the supervisor may take to answer.
const PATIENCE: Duration = Duration::from_secs(2);

/// How soon what did not arrive is tried again.
const RETRY: Duration = Duration::from_secs(2);

/// How often something shown is told again, for a supervisor that was restarted meanwhile.
const REMIND: Duration = Duration::from_secs(30);

/// Tells the bar. Dropping it takes everything back.
#[derive(Debug)]
pub struct Presence {
    thread: Sender<ChatPresence>,
    shown: ChatPresence,
}

impl Presence {
    /// Tells the supervisor at `socket`; nothing yet.
    #[must_use]
    pub fn new(socket: PathBuf) -> Self {
        let (thread, wanted) = channel();
        std::thread::spawn(move || tell(&socket, &wanted));
        Self {
            thread,
            shown: ChatPresence::default(),
        }
    }

    /// Shows `chat` from now on.
    pub fn show(&mut self, chat: ChatPresence) {
        if self.shown != chat {
            self.shown = chat.clone();
            let _ = self.thread.send(chat);
        }
    }
}

type Link = BufReader<UnixStream>;

fn tell(socket: &Path, wanted: &Receiver<ChatPresence>) {
    let mut chat = ChatPresence::default();
    let mut link: Option<Link> = None;
    let mut owed = false;
    loop {
        let nothing = chat == ChatPresence::default();
        let next = match (owed, nothing) {
            (true, _) => wanted.recv_timeout(RETRY),
            (false, false) => wanted.recv_timeout(REMIND),
            (false, true) => wanted.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(next) => chat = next,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        chat = wanted.try_iter().last().unwrap_or(chat);
        let arrived = publish(socket, &mut link, &chat).unwrap_or_else(|error| {
            tracing::debug!(%error, "the bar does not hear what the chat does");
            link = None;
            false
        });
        // Without a connection there is nothing to take back.
        let settled = arrived || (link.is_none() && chat == ChatPresence::default());
        owed = !settled;
    }
}

/// Whether the supervisor took `chat`.
fn publish(socket: &Path, link: &mut Option<Link>, chat: &ChatPresence) -> std::io::Result<bool> {
    let publish = IpcRequest::PublishChatPresence(chat.clone());
    if let Some(open) = link {
        // It may have ended unnoticed; then a new one is made.
        if let Ok(taken) = ask(open, &publish) {
            return Ok(taken);
        }
        *link = None;
    }
    // The supervisor could not look at this process while it has what the user said
    // (`listening.rs`), and would note a stranger.
    let hidden = dumpable_behavior().is_ok_and(|b| b == DumpableBehavior::NotDumpable);
    if hidden || *chat == ChatPresence::default() {
        return Ok(false);
    }
    if let Some(dir) = socket.parent() {
        trellis_proto::runtime_paths::verify_private_dir(dir)?;
    }
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut open = BufReader::new(stream);
    let hello = IpcRequest::Hello {
        role: ClientRole::Shell,
        protocol_version: CURRENT_PROTOCOL_VERSION,
    };
    let taken = ask(&mut open, &hello)? && ask(&mut open, &publish)?;
    *link = Some(open);
    Ok(taken)
}

/// Sends `request` and waits for the answer. Returns whether it was accepted.
fn ask(link: &mut Link, request: &IpcRequest) -> std::io::Result<bool> {
    let frame = encode_frame(request).map_err(std::io::Error::other)?;
    link.get_mut().write_all(frame.as_bytes())?;
    let most = u64::try_from(MAX_IPC_FRAME_BYTES).unwrap_or(u64::MAX);
    loop {
        let mut said = String::new();
        if link.by_ref().take(most).read_line(&mut said)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let event = decode_frame::<SupervisorEvent>(&said).map_err(std::io::Error::other)?;
        if let SupervisorEvent::Response(answer) = event {
            return Ok(answer == IpcResponse::Ok);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Takes a connection and what it says first; each request is answered with the next of
    /// `answers`.
    fn serve(
        listener: &UnixListener,
        answers: &[bool],
    ) -> Result<(UnixStream, Vec<IpcRequest>), Box<dyn std::error::Error>> {
        let (peer, _) = listener.accept()?;
        peer.set_read_timeout(Some(Duration::from_secs(10)))?;
        let said = read(&peer, answers)?;
        Ok((peer, said))
    }

    fn read(
        mut peer: &UnixStream,
        answers: &[bool],
    ) -> Result<Vec<IpcRequest>, Box<dyn std::error::Error>> {
        let mut said = Vec::new();
        let mut lines = BufReader::new(peer).lines();
        for ok in answers {
            said.push(decode_frame(&lines.next().ok_or("it hung up")??)?);
            let answer = if *ok {
                IpcResponse::Ok
            } else {
                IpcResponse::Error {
                    code: "session_locked".to_owned(),
                    message: String::new(),
                }
            };
            let frame = encode_frame(&SupervisorEvent::Response(answer))?;
            peer.write_all(frame.as_bytes())?;
        }
        Ok(said)
    }

    #[test]
    fn the_newest_state_arrives_whatever_happens_to_the_supervisor() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-presence-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket)?;
        let unseen = |unseen, needs_you| ChatPresence {
            unseen,
            needs_you,
            ..ChatPresence::default()
        };
        let mut presence = Presence::new(socket);
        presence.show(unseen(true, false));
        // Refused at first (locked), and tried again on the same connection.
        let (peer, said) = serve(&listener, &[true, false, true])?;
        let publish = IpcRequest::PublishChatPresence(unseen(true, false));
        assert_eq!(said.get(1..), Some([publish.clone(), publish].as_slice()));
        // The supervisor ends; the next change goes to the new one.
        drop(peer);
        presence.show(unseen(true, true));
        let (peer, said) = serve(&listener, &[true, true])?;
        let publish = IpcRequest::PublishChatPresence(unseen(true, true));
        assert_eq!(said.last(), Some(&publish));
        // Nothing to tell any more is told, too.
        presence.show(ChatPresence::default());
        let said = read(&peer, &[true])?;
        let publish = IpcRequest::PublishChatPresence(ChatPresence::default());
        assert_eq!(said, [publish]);
        // And its end is the end of the connection.
        drop(presence);
        assert!(read(&peer, &[true]).is_err());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
