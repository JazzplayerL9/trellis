//! Non-blocking background IPC publisher bridging live [`WmState`] and [`PrivacyState`]
//! snapshots from `trellis-comp --drm` to `trellis-supervisor`.
//!
//! Runs on a dedicated thread backed by a bounded `mpsc::sync_channel` so `trellis-comp`'s
//! DRM/Wayland frame loop can **never** stall even if `trellis-supervisor` is restarting
//! during `trellis-reload --shell`.

use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::time::Duration;

use tracing::{debug, info};
use trellis_proto::ipc::encode_frame;
use trellis_proto::{ClientRole, IpcRequest, PrivacyState, WmState};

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
        if self.last_wm.as_ref() != Some(wm)
            && enqueue_nonblocking(&self.tx, BridgeMsg::Wm(wm.clone()))
        {
            self.last_wm = Some(wm.clone());
        }
        if self.last_privacy.as_ref() != Some(privacy)
            && enqueue_nonblocking(&self.tx, BridgeMsg::Privacy(privacy.clone()))
        {
            self.last_privacy = Some(privacy.clone());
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
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let hello = encode_frame(&IpcRequest::Hello {
        role: ClientRole::Compositor,
        protocol_version: trellis_proto::CURRENT_PROTOCOL_VERSION,
    })
    .ok()?;
    stream.write_all(hello.as_bytes()).ok()?;
    stream.flush().ok()?;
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

    while let Ok(msg) = rx.recv() {
        match msg {
            BridgeMsg::Wm(wm) => latest_wm = Some(wm),
            BridgeMsg::Privacy(p) => latest_privacy = Some(p),
        }
        // Coalesce any queued updates so we always send only the freshest snapshot.
        while let Ok(more) = rx.try_recv() {
            match more {
                BridgeMsg::Wm(wm) => latest_wm = Some(wm),
                BridgeMsg::Privacy(p) => latest_privacy = Some(p),
            }
        }
        let was_disconnected = stream.is_none();
        if let Some(ref wm) = latest_wm {
            send_request(
                &mut stream,
                socket_path,
                &IpcRequest::PublishWmState(wm.clone()),
            );
        }
        if let Some(ref p) = latest_privacy {
            send_request(
                &mut stream,
                socket_path,
                &IpcRequest::SetPrivacyState(p.clone()),
            );
        }
        if was_disconnected && stream.is_some() {
            // Re-sync both halves right after reconnecting.
            if let Some(ref wm) = latest_wm {
                send_request(
                    &mut stream,
                    socket_path,
                    &IpcRequest::PublishWmState(wm.clone()),
                );
            }
        }
    }
}
