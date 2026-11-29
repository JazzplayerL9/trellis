//! Async Unix domain socket IPC server with hard frame-size limits and Privacy Blackout
//! severance.

use std::path::{Path, PathBuf};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info, warn};
use trellis_proto::{
    ClientRole, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, ProtoError, SupervisorEvent,
    ipc::{decode_frame, encode_frame},
};

use crate::broker::SupervisorBroker;
use crate::error::SupervisorError;

/// Binds a Unix domain socket at `socket_path` (removing any stale socket file first) and
/// returns the bound [`UnixListener`].
///
/// # Errors
/// Returns [`SupervisorError::Io`] if parent directory creation, stale socket cleanup, or
/// socket binding fails.
pub fn bind_socket(socket_path: &Path) -> Result<UnixListener, SupervisorError> {
    if let Some(parent) = socket_path.parent() {
        // Private 0700 directory owned by us; refuses planted/foreign dirs (e.g. under /tmp).
        trellis_proto::runtime_paths::ensure_private_dir(parent).map_err(|source| {
            SupervisorError::Io {
                path: parent.to_path_buf(),
                source,
            }
        })?;
    }
    if socket_path.exists() {
        std::fs::remove_file(socket_path).map_err(|source| SupervisorError::Io {
            path: socket_path.to_path_buf(),
            source,
        })?;
    }
    UnixListener::bind(socket_path).map_err(|source| SupervisorError::Io {
        path: socket_path.to_path_buf(),
        source,
    })
}

/// Runs the IPC accept loop until the task is cancelled or an unrecoverable listener error
/// occurs.
///
/// # Errors
/// Returns [`SupervisorError::Io`] if accepting from the listener fails.
pub async fn serve(
    listener: UnixListener,
    socket_path: PathBuf,
    broker: SupervisorBroker,
) -> Result<(), SupervisorError> {
    info!(path = %socket_path.display(), "trellis-supervisor IPC listening");
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|source| SupervisorError::Io {
                path: socket_path.clone(),
                source,
            })?;
        let client_broker = broker.clone();
        tokio::spawn(async move {
            handle_client(stream, client_broker).await;
        });
    }
}

/// Reads a single newline-terminated line into `out` while enforcing `max_bytes` *during*
/// the read so an adversarial peer cannot exhaust memory by omitting `\n`.
///
/// Returns `Ok(0)` on clean EOF.
///
/// # Errors
/// Returns [`ProtoError::FrameTooLarge`] if more than `max_bytes` are read before `\n`, or
/// wraps UTF-8 / I/O errors cleanly.
pub async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut String,
    max_bytes: usize,
) -> Result<usize, std::io::Error> {
    out.clear();
    let mut buf = Vec::new();
    let mut total: usize = 0;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        if let Some(newline_pos) = available.iter().position(|&b| b == b'\n') {
            let take = newline_pos + 1;
            if total.saturating_add(newline_pos) > max_bytes {
                reader.consume(take);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    ProtoError::FrameTooLarge {
                        size: total.saturating_add(newline_pos),
                        max: max_bytes,
                    },
                ));
            }
            if let Some(slice) = available.get(..take) {
                buf.extend_from_slice(slice);
            }
            total = total.saturating_add(take);
            reader.consume(take);
            break;
        }

        let len = available.len();
        if total.saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                ProtoError::FrameTooLarge {
                    size: total.saturating_add(len),
                    max: max_bytes,
                },
            ));
        }
        buf.extend_from_slice(available);
        total = total.saturating_add(len);
        reader.consume(len);
    }

    if total == 0 {
        return Ok(0);
    }

    let text = String::from_utf8(buf)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    out.push_str(&text);
    Ok(total)
}

async fn send_event<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    event: &SupervisorEvent,
) -> Result<(), ()> {
    let Ok(encoded) = encode_frame(event) else {
        return Err(());
    };
    writer.write_all(encoded.as_bytes()).await.map_err(|_| ())?;
    writer.flush().await.map_err(|_| ())
}

struct ClientSession {
    role: ClientRole,
    subscribed: bool,
}

enum ClientControl {
    Continue,
    Disconnect,
}

async fn dispatch_incoming_line<W: AsyncWriteExt + Unpin>(
    line: &str,
    session: &mut ClientSession,
    broker: &SupervisorBroker,
    write_half: &mut W,
) -> ClientControl {
    let req = match decode_frame::<IpcRequest>(line) {
        Ok(r) => r,
        Err(err) => {
            let resp = IpcResponse::Error {
                code: "bad_frame".to_owned(),
                message: err.to_string(),
            };
            return if send_event(write_half, &SupervisorEvent::Response(resp))
                .await
                .is_ok()
            {
                ClientControl::Continue
            } else {
                ClientControl::Disconnect
            };
        }
    };

    if let IpcRequest::Hello {
        role: claimed,
        protocol_version,
    } = req
    {
        if !trellis_proto::CURRENT_PROTOCOL_VERSION.accepts_client(protocol_version) {
            let resp = broker.handle_request(session.role, req).await;
            let _ = send_event(write_half, &SupervisorEvent::Response(resp)).await;
            return ClientControl::Disconnect;
        }
        session.role = claimed;
        if session.role.blocked_in_privacy_mode() && broker.is_privacy_active().await {
            let resp = IpcResponse::Error {
                code: "privacy_blackout".to_owned(),
                message: "connection rejected: Privacy Blackout Mode is active".to_owned(),
            };
            let _ = send_event(write_half, &SupervisorEvent::Response(resp)).await;
            return ClientControl::Disconnect;
        }
    }

    if matches!(req, IpcRequest::Subscribe) {
        if session.role.blocked_in_privacy_mode() && broker.is_privacy_active().await {
            let resp = IpcResponse::Error {
                code: "privacy_blackout".to_owned(),
                message: "subscription blocked: Privacy Blackout Mode is active".to_owned(),
            };
            let _ = send_event(write_half, &SupervisorEvent::Response(resp)).await;
            return ClientControl::Disconnect;
        }
        session.subscribed = true;
    }

    let resp = broker.handle_request(session.role, req).await;
    if send_event(write_half, &SupervisorEvent::Response(resp))
        .await
        .is_ok()
    {
        ClientControl::Continue
    } else {
        ClientControl::Disconnect
    }
}

async fn handle_client(stream: UnixStream, broker: SupervisorBroker) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    // Default unauthenticated role is least-privileged CLI until `Hello` is received.
    let mut session = ClientSession {
        role: ClientRole::Cli,
        subscribed: false,
    };
    let mut delta_rx = broker.subscribe_deltas();
    let mut privacy_rx = broker.subscribe_privacy_active();

    loop {
        tokio::select! {
            changed = privacy_rx.changed(), if session.role.blocked_in_privacy_mode() => {
                if changed.is_err() {
                    break;
                }
                if *privacy_rx.borrow() {
                    debug!(role = ?session.role, "severing client socket due to Privacy Blackout");
                    let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
                    break;
                }
            }
            delta = delta_rx.recv(), if session.subscribed => {
                match delta {
                    Ok(d) => {
                        if session.role.blocked_in_privacy_mode() && broker.is_privacy_active().await {
                            let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
                            break;
                        }
                        if send_event(&mut write_half, &SupervisorEvent::Delta(d)).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(skipped, role = ?session.role, "IPC subscriber lagged; dropping skipped deltas");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
            read_res = read_bounded_line(&mut reader, &mut line, MAX_IPC_FRAME_BYTES) => {
                match read_res {
                    Ok(0) => break,
                    Ok(_) => {
                        if matches!(
                            dispatch_incoming_line(&line, &mut session, &broker, &mut write_half).await,
                            ClientControl::Disconnect
                        ) {
                            break;
                        }
                    }
                    Err(err) => {
                        let resp = IpcResponse::Error {
                            code: "frame_error".to_owned(),
                            message: err.to_string(),
                        };
                        let _ = send_event(&mut write_half, &SupervisorEvent::Response(resp)).await;
                        break;
                    }
                }
            }
        }
    }
}
