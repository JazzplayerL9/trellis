//! Non-blocking background IPC publisher bridging live [`WmState`] and [`PrivacyState`]
//! snapshots from `trellis-comp --drm` to `trellis-supervisor`.
//!
//! Runs on a dedicated thread backed by a bounded `mpsc::sync_channel` so `trellis-comp`'s
//! DRM/Wayland frame loop can **never** stall even if `trellis-supervisor` is restarting
//! during `trellis-reload --shell`.
//!
//! Two invariants keep the link healthy for the whole session:
//! - **Replies are drained.** The supervisor answers every publish; a dedicated reader thread
//!   per connection discards those replies so the socket buffer never fills (which would
//!   otherwise block the supervisor and stall publishing after a few thousand updates).
//! - **State is re-pushed on reconnect.** While disconnected the bridge retries every
//!   [`RECONNECT_INTERVAL`] and, once connected, sends the latest snapshots even if nothing
//!   changed, so a restarted supervisor/shell never shows stale (e.g. privacy) state.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::time::Duration;

use tracing::{debug, info};
use trellis_proto::ipc::encode_frame;
use trellis_proto::{ClientRole, IpcRequest, PrivacyState, WmState};

/// How often a disconnected bridge retries the supervisor socket.
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

enum BridgeMsg {
    Wm(WmState),
    Privacy(PrivacyState),
}

/// Non-blocking handle used by `trellis-comp` to stream live state into `trellis-supervisor`.
pub struct SupervisorBridge {
    tx: SyncSender<BridgeMsg>,
    last_wm: Option<WmState>,
    last_privacy: Option<PrivacyState>,
}

impl SupervisorBridge {
    /// Spawns a background reconnecting publisher targeting `socket_path`.
    #[must_use]
    pub fn spawn(socket_path: PathBuf) -> Self {
        let (tx, rx) = mpsc::sync_channel::<BridgeMsg>(32);
        let _ = std::thread::Builder::new()
            .name("trellis-sup-bridge".to_owned())
            .spawn(move || run_bridge_loop(&socket_path, &rx));
        Self {
            tx,
            last_wm: None,
            last_privacy: None,
        }
    }

    /// Publishes `wm` and `privacy` only when either has changed since the last broadcast.
    pub fn publish_if_changed(&mut self, wm: &WmState, privacy: &PrivacyState) {
        // Privacy first, so a blackout is never queued behind a window-title update. If the
        // privacy change could not be queued (queue full), hold window state back too: it is
        // retried next frame together with privacy, never ahead of it.
        if self.last_privacy.as_ref() != Some(privacy) {
            if !enqueue_nonblocking(&self.tx, BridgeMsg::Privacy(privacy.clone())) {
                return;
            }
            self.last_privacy = Some(privacy.clone());
        }
        if self.last_wm.as_ref() != Some(wm)
            && enqueue_nonblocking(&self.tx, BridgeMsg::Wm(wm.clone()))
        {
            self.last_wm = Some(wm.clone());
        }
    }
}

fn enqueue_nonblocking(tx: &SyncSender<BridgeMsg>, msg: BridgeMsg) -> bool {
    match tx.try_send(msg) {
        Ok(()) => true,
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
    }
}

fn connect_and_handshake(socket_path: &PathBuf) -> Option<UnixStream> {
    if let Some(parent) = socket_path.parent() {
        trellis_proto::runtime_paths::verify_private_dir(parent).ok()?;
    }
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let hello = encode_frame(&IpcRequest::Hello {
        role: ClientRole::Compositor,
        protocol_version: trellis_proto::CURRENT_PROTOCOL_VERSION,
    })
    .ok()?;
    stream.write_all(hello.as_bytes()).ok()?;
    stream.flush().ok()?;
    // Drain and discard every supervisor reply/event on this connection; exits on EOF/error.
    if let Ok(mut reader) = stream.try_clone() {
        let _ = std::thread::Builder::new()
            .name("trellis-sup-drain".to_owned())
            .spawn(move || {
                let mut sink = [0_u8; 8192];
                while matches!(reader.read(&mut sink), Ok(n) if n > 0) {}
            });
    }
    info!(socket = %socket_path.display(), "trellis-comp connected to trellis-supervisor IPC");
    Some(stream)
}

fn send_request(stream: &mut Option<UnixStream>, socket_path: &PathBuf, req: &IpcRequest) {
    let Ok(frame) = encode_frame(req) else {
        return;
    };
    if stream.is_none() {
        *stream = connect_and_handshake(socket_path);
    }
    if let Some(s) = stream.as_mut()
        && (s.write_all(frame.as_bytes()).is_err() || s.flush().is_err())
    {
        debug!("trellis-supervisor IPC disconnected; will reconnect on next state update");
        *stream = None;
    }
}

fn run_bridge_loop(socket_path: &PathBuf, rx: &mpsc::Receiver<BridgeMsg>) {
    let mut stream: Option<UnixStream> = None;
    let mut latest_wm: Option<WmState> = None;
    let mut latest_privacy: Option<PrivacyState> = None;

    loop {
        // While disconnected, wake periodically to retry even if no state changes arrive.
        let timeout = if stream.is_some() {
            Duration::from_secs(3600)
        } else {
            RECONNECT_INTERVAL
        };
        match rx.recv_timeout(timeout) {
            Ok(msg) => match msg {
                BridgeMsg::Wm(wm) => latest_wm = Some(wm),
                BridgeMsg::Privacy(p) => latest_privacy = Some(p),
            },
            Err(RecvTimeoutError::Timeout) => {
                if stream.is_some() || (latest_wm.is_none() && latest_privacy.is_none()) {
                    continue;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Coalesce any queued updates so we always send only the freshest snapshot.
        while let Ok(more) = rx.try_recv() {
            match more {
                BridgeMsg::Wm(wm) => latest_wm = Some(wm),
                BridgeMsg::Privacy(p) => latest_privacy = Some(p),
            }
        }
        // `send_request` (re)connects as needed, so after a reconnect both halves are
        // re-pushed here even if they did not change. Privacy goes FIRST: if a blackout began
        // in this batch, AI/MCP clients are severed before any window titles are published.
        if let Some(ref p) = latest_privacy {
            send_request(
                &mut stream,
                socket_path,
                &IpcRequest::SetPrivacyState(p.clone()),
            );
        }
        if let Some(ref wm) = latest_wm {
            send_request(
                &mut stream,
                socket_path,
                &IpcRequest::PublishWmState(wm.clone()),
            );
        }
    }
}
