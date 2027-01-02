//! Non-blocking background IPC publisher bridging live [`WmState`] and [`PrivacyState`]
//! snapshots from `trellis-comp --drm` to `trellis-supervisor`.
//!
//! Runs on a dedicated thread backed by a bounded `mpsc::sync_channel` so `trellis-comp`'s
//! DRM/Wayland frame loop can **never** stall even if `trellis-supervisor` is restarting
//! during `trellis-reload --shell`.
//!
//! Two invariants keep the link healthy for the whole session:
//! - **Replies are drained.** The supervisor answers every publish; a dedicated reader thread
//!   per connection reads those replies so the socket buffer never fills (which would
//!   otherwise block the supervisor and stall publishing after a few thousand updates). The
//!   only things it keeps are [`SupervisorEvent::Action`], [`SupervisorEvent::Document`] and
//!   [`SupervisorEvent::RunCommand`], what the AI does and the commands the user approved, which
//!   wait for
//!   [`SupervisorBridge::take_actions`] ([`crate::ai_actions`]).
//! - **State is re-pushed on reconnect.** While disconnected the bridge retries every
//!   [`RECONNECT_INTERVAL`] and, once connected, sends the latest snapshots even if nothing
//!   changed, so a restarted supervisor/shell never shows stale (e.g. privacy) state.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use tracing::{debug, info};
use trellis_proto::ai_actions::MAX_ACTION_AGE;
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    ActionResult, ClientRole, IpcRequest, MAX_IPC_FRAME_BYTES, PrivacyState, SupervisorEvent,
    WmState,
};

/// How often a disconnected bridge retries the supervisor socket.
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

enum BridgeMsg {
    Wm(Arc<WmState>),
    Privacy(PrivacyState),
    Answer(u64, ActionResult),
}

/// Most actions waiting for the frame loop. The supervisor hands over one at a time, so this
/// only bounds a misbehaving one; the excess is dropped and times out there.
const MAX_WAITING_ACTIONS: usize = 16;

/// Non-blocking handle used by `trellis-comp` to stream live state into `trellis-supervisor`.
pub struct SupervisorBridge {
    tx: SyncSender<BridgeMsg>,
    last_wm: Option<Arc<WmState>>,
    last_privacy: Option<PrivacyState>,
    actions: Receiver<(Instant, SupervisorEvent)>,
}

/// Where the reader thread puts the actions it receives.
#[derive(Clone)]
struct ActionInbox {
    queue: SyncSender<(Instant, SupervisorEvent)>,
    /// Called after an action was queued, from the reader thread.
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ActionInbox {
    /// Queues `request` (dropped if the queue is full) and wakes whoever takes actions.
    fn deliver(&self, request: SupervisorEvent) {
        let _ = self.queue.try_send((Instant::now(), request));
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

impl SupervisorBridge {
    /// Spawns a background reconnecting publisher targeting `socket_path`.
    #[must_use]
    pub fn spawn(socket_path: PathBuf) -> Self {
        Self::spawn_inner(socket_path, None)
    }

    /// As [`Self::spawn`]; `wake` is called (on the bridge's reader thread) whenever an
    /// action arrives, so a frame loop that sleeps between events can call
    /// [`Self::take_actions`] at once instead of at its next tick.
    #[must_use]
    pub fn spawn_with_waker(socket_path: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self::spawn_inner(socket_path, Some(Arc::new(wake)))
    }

    fn spawn_inner(socket_path: PathBuf, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<BridgeMsg>(32);
        let (queue, actions) = mpsc::sync_channel(MAX_WAITING_ACTIONS);
        let action_tx = ActionInbox { queue, wake };
        let _ = std::thread::Builder::new()
            .name("trellis-sup-bridge".to_owned())
            .spawn(move || run_bridge_loop(&socket_path, &rx, &action_tx));
        Self {
            tx,
            last_wm: None,
            last_privacy: None,
            actions,
        }
    }

    /// The AI's actions and documents and approved commands ([`SupervisorEvent::Action`],
    /// [`SupervisorEvent::Document`], [`SupervisorEvent::Scene`],
    /// [`SupervisorEvent::RunCommand`], nothing else) that arrived since the last call. Never
    /// blocks.
    #[must_use]
    pub fn take_actions(&self) -> Vec<SupervisorEvent> {
        self.actions
            .try_iter()
            .filter(|(arrived, _)| arrived.elapsed() < MAX_ACTION_AGE)
            .map(|(_, request)| request)
            .collect()
    }

    /// Answers action `id`, after everything published before this call. An answer that cannot
    /// be queued is dropped; the supervisor then reports a timeout.
    pub fn answer(&self, id: u64, result: ActionResult) {
        let _ = enqueue_nonblocking(&self.tx, BridgeMsg::Answer(id, result));
    }

    /// Publishes `wm` and `privacy` only when either has changed since the last broadcast.
    ///
    /// Returns `false` if a change could not be queued (the queue is full): the caller must
    /// call again soon, so that a privacy change is never left unsent.
    pub fn publish_if_changed(&mut self, wm: &Arc<WmState>, privacy: &PrivacyState) -> bool {
        // Privacy first, so a blackout is never queued behind a window-title update. If the
        // privacy change could not be queued (queue full), hold window state back too: it is
        // retried next frame together with privacy, never ahead of it.
        if self.last_privacy.as_ref() != Some(privacy) {
            if !enqueue_nonblocking(&self.tx, BridgeMsg::Privacy(privacy.clone())) {
                return false;
            }
            self.last_privacy = Some(privacy.clone());
        }
        let told = self.last_wm.as_ref();
        if !told.is_some_and(|told| Arc::ptr_eq(told, wm) || told == wm) {
            if !enqueue_nonblocking(&self.tx, BridgeMsg::Wm(Arc::clone(wm))) {
                return false;
            }
            self.last_wm = Some(Arc::clone(wm));
        }
        true
    }
}

fn enqueue_nonblocking(tx: &SyncSender<BridgeMsg>, msg: BridgeMsg) -> bool {
    match tx.try_send(msg) {
        Ok(()) => true,
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
    }
}

/// Reads one connection until it ends, passing on actions and discarding everything else.
fn read_supervisor(stream: UnixStream, actions: &ActionInbox) {
    let limit = u64::try_from(MAX_IPC_FRAME_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.by_ref().take(limit).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {}
            _ => return,
        }
        // An oversized frame is read in pieces, none of which decodes.
        if let Ok(text) = std::str::from_utf8(&line)
            && let Ok(
                request @ (SupervisorEvent::Action(_)
                | SupervisorEvent::RunCommand(_)
                | SupervisorEvent::Document(_)
                | SupervisorEvent::Scene(_)),
            ) = decode_frame(text)
        {
            actions.deliver(request);
        }
    }
}

fn connect_and_handshake(socket_path: &PathBuf, actions: &ActionInbox) -> Option<UnixStream> {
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
    // A supervisor too old to know this answers with an error, which is discarded.
    let serve = encode_frame(&IpcRequest::ServeActions).ok()?;
    stream.write_all(serve.as_bytes()).ok()?;
    stream.flush().ok()?;
    if let Ok(reader) = stream.try_clone() {
        let actions = actions.clone();
        let _ = std::thread::Builder::new()
            .name("trellis-sup-drain".to_owned())
            .spawn(move || read_supervisor(reader, &actions));
    }
    info!(socket = %socket_path.display(), "trellis-comp connected to trellis-supervisor IPC");
    Some(stream)
}

/// Writes `req` if connected; a failed write drops the connection.
fn send_request(stream: &mut Option<UnixStream>, req: &IpcRequest) {
    let Ok(frame) = encode_frame(req) else {
        return;
    };
    if let Some(s) = stream.as_mut()
        && (s.write_all(frame.as_bytes()).is_err() || s.flush().is_err())
    {
        debug!("trellis-supervisor IPC disconnected; will reconnect on next state update");
        *stream = None;
    }
}

fn run_bridge_loop(socket_path: &PathBuf, rx: &Receiver<BridgeMsg>, actions: &ActionInbox) {
    let mut stream: Option<UnixStream> = None;
    let mut latest_wm: Option<Arc<WmState>> = None;
    let mut latest_privacy: Option<PrivacyState> = None;

    loop {
        // While disconnected, wake periodically to retry even if no state changes arrive.
        let timeout = if stream.is_some() {
            Duration::from_secs(3600)
        } else {
            RECONNECT_INTERVAL
        };
        let mut changed = false;
        let mut answers: Vec<IpcRequest> = Vec::new();
        let first = match rx.recv_timeout(timeout) {
            Ok(msg) => Some(msg),
            Err(RecvTimeoutError::Timeout) => {
                if stream.is_some() || (latest_wm.is_none() && latest_privacy.is_none()) {
                    continue;
                }
                None
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Coalesce any queued updates so we always send only the freshest snapshot.
        for msg in first.into_iter().chain(rx.try_iter()) {
            match msg {
                BridgeMsg::Wm(wm) => {
                    latest_wm = Some(wm);
                    changed = true;
                }
                BridgeMsg::Privacy(p) => {
                    latest_privacy = Some(p);
                    changed = true;
                }
                BridgeMsg::Answer(id, outcome) => {
                    answers.push(IpcRequest::AnswerAction { id, outcome });
                }
            }
        }
        // (Re)connect as needed; after a reconnect both halves are re-pushed even if they did
        // not change. Privacy goes FIRST: if a blackout began in this batch, AI/MCP clients are
        // severed before any window titles are published.
        if stream.is_none() {
            stream = connect_and_handshake(socket_path, actions);
            changed = true;
            // Whoever asked was connected to the supervisor that is gone.
            answers.clear();
        }
        if changed {
            if let Some(ref p) = latest_privacy {
                send_request(&mut stream, &IpcRequest::SetPrivacyState(p.clone()));
            }
            if let Some(ref wm) = latest_wm {
                send_request(&mut stream, &IpcRequest::PublishWmState(WmState::clone(wm)));
            }
        }
        // Answers go last, so whoever asked finds the new state in the next snapshot.
        for answer in answers {
            send_request(&mut stream, &answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ActionReport, ActionRequest, DesktopAction};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_action_that_waited_too_long_is_dropped() -> TestResult {
        let (tx, _rx) = mpsc::sync_channel(1);
        let (action_tx, actions) = mpsc::sync_channel(2);
        let bridge = SupervisorBridge {
            tx,
            last_wm: None,
            last_privacy: None,
            actions,
        };
        let request = |id| {
            SupervisorEvent::Action(ActionRequest {
                id,
                action: DesktopAction::FocusWindow { window_id: 1 },
            })
        };
        let long_ago = Instant::now()
            .checked_sub(MAX_ACTION_AGE)
            .ok_or("the machine just started")?;
        action_tx.send((long_ago, request(1)))?;
        action_tx.send((Instant::now(), request(2)))?;
        assert_eq!(bridge.take_actions(), [request(2)]);
        Ok(())
    }

    /// What the supervisor reports as failed must not happen after that.
    #[test]
    fn a_late_action_is_done_before_the_supervisor_gives_up() {
        let slowest = MAX_ACTION_AGE + crate::ai_actions::LEVEL_TIMEOUT;
        assert!(slowest < trellis_proto::ai_actions::ACTION_TIMEOUT);
    }

    /// Whoever asked for a change looks at the desktop next, and must find it changed.
    #[test]
    fn the_new_state_goes_out_before_the_answer() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut server = crate::HeadlessWaylandServer::bind_in_dir(
            &dir,
            "wayland-order-test",
            trellis_proto::TrellisConfig::default(),
            1280,
            720,
        )?;
        let (tx, rx) = mpsc::sync_channel(8);
        let (action_tx, actions) = mpsc::sync_channel(1);
        let mut bridge = SupervisorBridge {
            tx,
            last_wm: None,
            last_privacy: None,
            actions,
        };
        action_tx.send((
            Instant::now(),
            SupervisorEvent::Action(ActionRequest {
                id: 7,
                action: DesktopAction::SwitchTag(trellis_proto::ai_actions::TagView {
                    output: None,
                    tag_mask: 0b10,
                }),
            }),
        ))?;
        crate::ai_actions::ActionServer::isolated().tick(&mut server, &mut bridge);
        let sent: Vec<BridgeMsg> = rx.try_iter().collect();
        std::fs::remove_dir_all(&dir)?;
        let [.., BridgeMsg::Wm(wm), BridgeMsg::Answer(7, Ok(_))] = sent.as_slice() else {
            return Err("the answer is not last, right after the new state".into());
        };
        assert_eq!(wm.outputs.first().map(|o| o.selected_tags), Some(0b10));
        Ok(())
    }

    #[test]
    fn an_arriving_action_wakes_the_frame_loop() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let woken = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&woken);
        let (queue, actions) = mpsc::sync_channel(1);
        let inbox = ActionInbox {
            queue,
            wake: Some(Arc::new(move || {
                let _ = counter.fetch_add(1, Ordering::SeqCst);
            })),
        };
        let request = |id| {
            SupervisorEvent::Action(ActionRequest {
                id,
                action: DesktopAction::FocusWindow { window_id: 1 },
            })
        };
        inbox.deliver(request(1));
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        // A full queue drops the action; the wake-up is harmless.
        inbox.deliver(request(2));
        assert_eq!(woken.load(Ordering::SeqCst), 2);
        let got: Vec<_> = actions.try_iter().map(|(_, r)| r).collect();
        assert_eq!(got, [request(1)]);
        // Without a waker, delivering still queues.
        let (queue, actions) = mpsc::sync_channel(1);
        ActionInbox { queue, wake: None }.deliver(request(3));
        assert_eq!(actions.try_iter().count(), 1);
    }

    #[test]
    fn publishing_reports_what_could_not_be_queued() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (_action_tx, actions) = mpsc::sync_channel(1);
        let mut bridge = SupervisorBridge {
            tx,
            last_wm: None,
            last_privacy: None,
            actions,
        };
        let (wm, privacy) = (Arc::new(WmState::default()), PrivacyState::default());
        // Room for one message: privacy goes first, the window state has to wait.
        assert!(!bridge.publish_if_changed(&wm, &privacy));
        assert!(matches!(rx.try_recv(), Ok(BridgeMsg::Privacy(_))));
        assert!(bridge.publish_if_changed(&wm, &privacy));
        assert!(matches!(rx.try_recv(), Ok(BridgeMsg::Wm(_))));
        // Nothing changed: nothing is sent, and nothing is owed.
        assert!(bridge.publish_if_changed(&wm, &privacy));
        assert!(rx.try_recv().is_err());
    }

    /// Ids start over in a new supervisor, so an answer meant for the old one could be taken
    /// for something else there.
    #[test]
    fn an_answer_from_before_the_connection_is_not_sent() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        trellis_proto::runtime_paths::ensure_private_dir(&dir)?;
        let socket = dir.join("supervisor.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        let bridge = SupervisorBridge::spawn(socket);
        let report = |summary: &str| {
            Ok(ActionReport {
                summary: summary.to_owned(),
                undo: None,
                document: None,
                scene: None,
                saving: None,
            })
        };
        bridge.answer(1, report("old"));
        let (stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        bridge.answer(2, report("new"));
        let mut first = None;
        for line in BufReader::new(stream).lines() {
            if let IpcRequest::AnswerAction { id, .. } = decode_frame(&line?)? {
                first = Some(id);
                break;
            }
        }
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(first, Some(2));
        Ok(())
    }
}
