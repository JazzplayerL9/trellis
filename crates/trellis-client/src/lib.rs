//! # trellis-client
//!
//! One-shot questions to `trellis-supervisor` for command-line tools and daemons: "what does
//! the desktop look like right now?" and "is Privacy Blackout on?".
//!
//! A query connects to the supervisor socket as an unprivileged CLI client (no `Hello`), sends
//! `GetSnapshot` and reads until it gets an answer. A missing socket means no Trellis session
//! is running, so there is no desktop and no blackout. That case is reported as
//! [`Answer::NoSession`] and is not an error. Any other failure is an error. Callers that gate
//! AI work on the answer must treat errors as "blackout may be on" (fail closed); see
//! [`require_clear`].
//!
//! [`act`] and [`undo`] ask the desktop to do something (see [`actions`]).

pub mod actions;

pub use actions::{
    act, end_program, open_document, propose, save_scene, start_scene, system_report, undo,
    web_lookup,
};

use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, StateSnapshot, SupervisorEvent};

/// How long the supervisor gets to answer.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(3);

/// Most frames read while looking for the answer.
const MAX_FRAMES: usize = 16;

/// What the supervisor said.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// The current desktop state (blackout is off).
    Snapshot(Box<StateSnapshot>),
    /// Privacy Blackout is on; no state is shared.
    Blackout,
    /// No supervisor socket exists: no Trellis session is running.
    NoSession,
}

/// Why a query failed.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The socket could not be reached or read.
    #[error("supervisor at {path}: {source}")]
    Io {
        /// The socket path.
        path: String,
        /// The error.
        source: std::io::Error,
    },
    /// The supervisor's reply could not be understood.
    #[error("supervisor reply: {0}")]
    Protocol(String),
    /// No answer in time.
    #[error("the supervisor did not answer within {0:?}")]
    Timeout(Duration),
    /// The supervisor answered with an error.
    #[error("the supervisor refused: {code}: {message}")]
    Refused {
        /// Its error code.
        code: String,
        /// Its message.
        message: String,
    },
}

/// Privacy Blackout is on (returned by [`require_clear`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Privacy Blackout is active")]
pub struct BlackoutActive;

/// Interprets one supervisor event: `None` means "not the answer, keep reading".
///
/// # Errors
/// Returns [`ClientError::Refused`] for an error reply other than a blackout refusal.
pub fn answer_from_event(event: SupervisorEvent) -> Result<Option<Answer>, ClientError> {
    Ok(match event {
        SupervisorEvent::Response(IpcResponse::Snapshot(snapshot)) => {
            Some(if snapshot.privacy.active {
                Answer::Blackout
            } else {
                Answer::Snapshot(snapshot)
            })
        }
        SupervisorEvent::PrivacyBlackoutDisconnect => Some(Answer::Blackout),
        SupervisorEvent::Response(IpcResponse::Error { code, .. })
            if code == "privacy_blackout" =>
        {
            Some(Answer::Blackout)
        }
        SupervisorEvent::Response(IpcResponse::Error { code, message }) => {
            return Err(ClientError::Refused { code, message });
        }
        _ => None,
    })
}

/// Asks the supervisor at `socket` for a snapshot.
///
/// # Errors
/// See [`ClientError`]. A missing socket is [`Answer::NoSession`], not an error.
pub async fn query(socket: &Path) -> Result<Answer, ClientError> {
    let requests = [IpcRequest::GetSnapshot];
    let answer = converse(socket, &requests, QUERY_TIMEOUT, answer_from_event).await?;
    Ok(answer.unwrap_or(Answer::NoSession))
}

/// Connects to `socket`, sends `requests` and reads events until `pick` recognizes the
/// answer. `None` means the socket does not exist.
pub(crate) async fn converse<T: Send>(
    socket: &Path,
    requests: &[IpcRequest],
    timeout: Duration,
    pick: impl Fn(SupervisorEvent) -> Result<Option<T>, ClientError> + Send + Sync,
) -> Result<Option<T>, ClientError> {
    let io = |source| ClientError::Io {
        path: socket.display().to_string(),
        source,
    };
    let stream = match tokio::net::UnixStream::connect(socket).await {
        Ok(stream) => stream,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    tokio::time::timeout(timeout, async {
        let (read_half, mut write_half) = stream.into_split();
        for request in requests {
            let frame = encode_frame(request).map_err(|e| ClientError::Protocol(e.to_string()))?;
            // A supervisor that refuses the first request may already have hung up; what it
            // said is still there to read.
            if write_half.write_all(frame.as_bytes()).await.is_err() {
                break;
            }
        }
        // Bound the whole exchange; `decode_frame` then bounds each frame.
        let budget = MAX_IPC_FRAME_BYTES
            .saturating_add(1)
            .saturating_mul(MAX_FRAMES);
        let mut reader = BufReader::new(read_half.take(u64::try_from(budget).unwrap_or(u64::MAX)));
        let mut line = String::new();
        for _ in 0..MAX_FRAMES {
            line.clear();
            if reader.read_line(&mut line).await.map_err(io)? == 0 {
                return Err(ClientError::Protocol(
                    "the supervisor closed the connection".into(),
                ));
            }
            if let Ok(event) = decode_frame::<SupervisorEvent>(&line)
                && let Some(answer) = pick(event)?
            {
                return Ok(Some(answer));
            }
        }
        Err(ClientError::Protocol(
            "no answer in the supervisor's reply".into(),
        ))
    })
    .await
    .map_err(|_| ClientError::Timeout(timeout))?
}

/// Starting AI-scoped work is allowed when blackout is off or no session runs.
///
/// # Errors
/// Returns [`BlackoutActive`] during blackout.
pub const fn require_clear(answer: &Answer) -> Result<(), BlackoutActive> {
    match answer {
        Answer::Snapshot(_) | Answer::NoSession => Ok(()),
        Answer::Blackout => Err(BlackoutActive),
    }
}

/// The focused window in `snapshot`, if any.
#[must_use]
pub fn focused_window(snapshot: &StateSnapshot) -> Option<&trellis_proto::state::WindowSummary> {
    let id = snapshot.wm.focused_window_id?;
    snapshot.wm.windows.iter().find(|w| w.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::state::WindowSummary;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn events_map_to_answers() -> TestResult {
        let mut snap = StateSnapshot::default();
        let clear = SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snap.clone())));
        assert!(matches!(
            answer_from_event(clear)?,
            Some(Answer::Snapshot(_))
        ));
        snap.privacy.active = true;
        let dark = SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snap)));
        assert_eq!(answer_from_event(dark)?, Some(Answer::Blackout));
        assert_eq!(
            answer_from_event(SupervisorEvent::PrivacyBlackoutDisconnect)?,
            Some(Answer::Blackout)
        );
        let refused = |code: &str| {
            SupervisorEvent::Response(IpcResponse::Error {
                code: code.into(),
                message: "m".into(),
            })
        };
        assert_eq!(
            answer_from_event(refused("privacy_blackout"))?,
            Some(Answer::Blackout)
        );
        assert!(matches!(
            answer_from_event(refused("permission_denied")),
            Err(ClientError::Refused { .. })
        ));
        assert_eq!(
            answer_from_event(SupervisorEvent::Response(IpcResponse::Pong))?,
            None
        );
        Ok(())
    }

    #[test]
    fn only_blackout_blocks() {
        assert!(require_clear(&Answer::NoSession).is_ok());
        assert!(require_clear(&Answer::Snapshot(Box::default())).is_ok());
        assert_eq!(require_clear(&Answer::Blackout), Err(BlackoutActive));
    }

    #[test]
    fn focused_window_is_looked_up_by_id() {
        let mut snap = StateSnapshot::default();
        assert!(focused_window(&snap).is_none());
        let window = |id: u64, title: &str| WindowSummary {
            id,
            app_id: String::new(),
            title: title.into(),
            output: String::new(),
            tag_mask: 1,
            floating: false,
            fullscreen: false,
            urgent: false,
            geometry: trellis_proto::state::Rect::default(),
            pid: None,
        };
        snap.wm.windows = vec![window(1, "a"), window(2, "b")];
        snap.wm.focused_window_id = Some(2);
        assert_eq!(focused_window(&snap).map(|w| w.title.as_str()), Some("b"));
        snap.wm.focused_window_id = Some(9);
        assert!(focused_window(&snap).is_none());
    }

    #[tokio::test]
    async fn missing_socket_is_no_session_and_mute_supervisor_times_out() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-client-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        assert_eq!(query(&dir.join("absent.sock")).await?, Answer::NoSession);
        let mute = dir.join("mute.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&mute)?;
        assert!(matches!(query(&mute).await, Err(ClientError::Timeout(_))));
        // A socket file nobody listens on (a crashed supervisor) is an error, not "no
        // session": something was running, so blackout may still be in force.
        let stale = dir.join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale)?);
        assert!(matches!(query(&stale).await, Err(ClientError::Io { .. })));
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
