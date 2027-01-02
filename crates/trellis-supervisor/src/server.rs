//! Async Unix domain socket IPC server with hard frame-size limits and Privacy Blackout
//! severance.

use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info, warn};
use trellis_proto::confirm::Proposal;
use trellis_proto::line_reader::BoundedLineReader;
use trellis_proto::{
    ClientRole, HealthSeverity, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, SupervisorEvent,
    ipc::{decode_frame, encode_frame},
};
use trellis_proto::{StateDelta, VoiceState};

use crate::broker::presence::Owner;

use crate::actions::ServingLink;
use crate::broker::{SupervisorBroker, denied};
use crate::confirm::{Asking, ConfirmingPanel, ShownQuestion};
use crate::error::SupervisorError;
use crate::role_verify::RoleVerifier;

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

/// Runs the IPC accept loop with the production [`RoleVerifier`] (`/proc/<pid>/exe`
/// file-name check) until the task is cancelled or an unrecoverable listener error occurs.
///
/// # Errors
/// Returns [`SupervisorError::Io`] if accepting from the listener fails.
pub async fn serve(
    listener: UnixListener,
    socket_path: PathBuf,
    broker: SupervisorBroker,
) -> Result<(), SupervisorError> {
    serve_with_verifier(listener, socket_path, broker, RoleVerifier::default()).await
}

/// Runs the IPC accept loop, verifying privileged `Hello` role claims with `verifier`.
///
/// Tests (which run inside the cargo harness binary, not `trellis-comp`) inject a policy
/// here; production should use [`serve`]. See [`crate::role_verify`] for what verification
/// does and does not guarantee.
///
/// # Errors
/// Returns [`SupervisorError::Io`] if accepting from the listener fails.
pub async fn serve_with_verifier(
    listener: UnixListener,
    socket_path: PathBuf,
    broker: SupervisorBroker,
    verifier: RoleVerifier,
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
        let binding = ConnectionBinding::Public(verifier.clone());
        tokio::spawn(async move {
            handle_client(stream, client_broker, binding).await;
        });
    }
}

/// An unprivileged role the supervisor may assign to a connection it created itself.
///
/// This is deliberately a separate type from [`ClientRole`]: privileged roles
/// (`Compositor`, `Shell`, `SystemDaemon`) cannot be expressed, so no code path can hand a
/// helper a socket that carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignedRole {
    /// A local AI agent helper.
    AiAgent,
    /// An MCP server or client helper.
    ExternalMcp,
}

impl AssignedRole {
    /// The wire role this assignment fixes for the connection.
    #[must_use]
    pub const fn client_role(self) -> ClientRole {
        match self {
            Self::AiAgent => ClientRole::AiAgent,
            Self::ExternalMcp => ClientRole::ExternalMcp,
        }
    }
}

/// How a connection's role is established.
///
/// - **`Public`**: the client connected to the supervisor's listening socket and claims a role
///   in `Hello`; privileged claims are checked by the [`RoleVerifier`] (a best-effort check,
///   see [`crate::role_verify`]).
/// - **`Assigned`**: the supervisor created the connection itself (a `socketpair` handed to a
///   sandboxed helper, see [`crate::helpers`]) and fixed its role before the peer could send
///   anything. The peer never claims a role; a `Hello` naming a different one is refused.
///   This is the trust boundary: the helper runs in a sandbox that cannot reach the public
///   socket, so this connection is the only one it has.
#[derive(Debug, Clone)]
pub enum ConnectionBinding {
    /// Connected to the public socket; the role is claimed and verified.
    Public(RoleVerifier),
    /// Created by the supervisor with a fixed role.
    Assigned(AssignedRole),
}

/// Serves a connection the supervisor created itself, with its role fixed to `role`.
///
/// The role is in force from the first byte: before `Hello` (and even if `Hello` never
/// comes), the connection is treated as `role`, including Privacy Blackout severance.
pub fn serve_assigned_connection(
    stream: UnixStream,
    broker: SupervisorBroker,
    role: AssignedRole,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        handle_client(stream, broker, ConnectionBinding::Assigned(role)).await;
    })
}

async fn send_event<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    event: &SupervisorEvent,
) -> Result<(), ()> {
    let Ok(encoded) = encode_frame(event) else {
        return Err(());
    };
    // A client that stops reading must not pin this task (and its fd) forever: give up after
    // SEND_TIMEOUT and let the caller drop the connection.
    let write = async {
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await
    };
    match tokio::time::timeout(SEND_TIMEOUT, write).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(()),
    }
}

/// `true` if a Privacy Blackout began after a connection saw `seen_epoch` (even if it has
/// already ended again): blocked roles must then be severed, they may have missed it.
#[must_use]
pub const fn blackout_started_since(seen_epoch: u64, epoch_now: u64) -> bool {
    epoch_now != seen_epoch
}

/// Whether a blocked-role connection must be severed instead of being sent `delta`: the delta
/// itself announces a blackout, or one began since the connection subscribed.
#[must_use]
pub const fn must_sever_before_delta(delta: &StateDelta, seen_epoch: u64, epoch_now: u64) -> bool {
    matches!(delta, StateDelta::PrivacyUpdated(p) if p.active)
        || blackout_started_since(seen_epoch, epoch_now)
}

/// Longest a single event write may block on a slow/stalled client before it is dropped.
pub const SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Decides whether a `Hello` may claim `claimed` on a connection with `binding`.
///
/// On an assigned connection the only acceptable claim is the assigned role itself
/// (`role_mismatch` otherwise); no verifier is consulted, because the binding is the proof. On
/// the public socket, privileged claims go through the [`RoleVerifier`] (`role_unverified`).
///
/// # Errors
/// Returns the wire error code and a human-readable message for a refused claim.
pub fn check_role_claim(
    binding: &ConnectionBinding,
    claimed: ClientRole,
    peer_pid: Option<i32>,
) -> Result<(), (&'static str, String)> {
    match binding {
        ConnectionBinding::Assigned(assigned) if claimed != assigned.client_role() => Err((
            "role_mismatch",
            format!(
                "this connection is assigned role `{:?}`; it cannot claim `{claimed:?}`",
                assigned.client_role()
            ),
        )),
        ConnectionBinding::Assigned(_) => Ok(()),
        ConnectionBinding::Public(verifier) => {
            verifier.verify(claimed, peer_pid).map_err(|rejection| {
                (
                    "role_unverified",
                    format!("role `{claimed:?}` rejected: {rejection}"),
                )
            })
        }
    }
}

struct ClientSession {
    role: ClientRole,
    subscribed: bool,
    /// Set after the first accepted `Hello`; roles are immutable for the connection.
    hello_done: bool,
    /// Its last accepted voice state was `Listening`.
    listening: bool,
    /// Set once it said what the chat does.
    chat: Option<Owner>,
    /// Peer PID captured from `SO_PEERCRED` at accept time.
    peer_pid: Option<i32>,
    /// How the role is established (claimed on the public socket, or fixed by us).
    binding: ConnectionBinding,
    /// Set once a compositor offered to carry out AI actions on this connection.
    serving: Option<ServingLink>,
    /// Set while the chat panel shows a question on this connection.
    confirming: Option<ConfirmingPanel>,
    /// Set while this connection waits for the user's decision.
    asking: Option<Asking>,
}

impl ClientSession {
    /// A public connection starts as least-privileged CLI until `Hello`; an assigned one has
    /// its fixed role from the first byte.
    const fn new(binding: ConnectionBinding, peer_pid: Option<i32>) -> Self {
        let role = match &binding {
            ConnectionBinding::Public(_) => ClientRole::Cli,
            ConnectionBinding::Assigned(assigned) => assigned.client_role(),
        };
        Self {
            role,
            subscribed: false,
            hello_done: false,
            listening: false,
            chat: None,
            peer_pid,
            binding,
            serving: None,
            confirming: None,
            asking: None,
        }
    }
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
        if session.hello_done {
            // A role is fixed for the lifetime of the connection: re-identifying could
            // escalate privileges or dodge Privacy Blackout severance.
            let resp = IpcResponse::Error {
                code: "duplicate_hello".to_owned(),
                message: format!(
                    "Hello already accepted for role `{:?}`; roles cannot change mid-session",
                    session.role
                ),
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
        if !trellis_proto::CURRENT_PROTOCOL_VERSION.accepts_client(protocol_version) {
            let resp = broker.handle_request(session.role, req).await;
            let _ = send_event(write_half, &SupervisorEvent::Response(resp)).await;
            return ClientControl::Disconnect;
        }
        if let Err((code, message)) = check_role_claim(&session.binding, claimed, session.peer_pid)
        {
            warn!(role = ?claimed, %code, %message, "rejected role claim");
            let _ = broker
                .record_health("ipc", HealthSeverity::Warning, format!("{code}: {message}"))
                .await;
            let resp = IpcResponse::Error {
                code: code.to_owned(),
                message,
            };
            let _ = send_event(write_half, &SupervisorEvent::Response(resp)).await;
            return ClientControl::Disconnect;
        }
        session.role = claimed;
        session.hello_done = true;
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

    let Some(resp) = respond(req, session, broker).await else {
        return ClientControl::Continue;
    };
    if send_event(write_half, &SupervisorEvent::Response(resp))
        .await
        .is_ok()
    {
        ClientControl::Continue
    } else {
        ClientControl::Disconnect
    }
}

/// Answers a request: here if it is about this very connection, noting what the connection's
/// end must undo, else by the broker. `None` if the answer comes later.
async fn respond(
    req: IpcRequest,
    session: &mut ClientSession,
    broker: &SupervisorBroker,
) -> Option<IpcResponse> {
    let response = match (req, session.role) {
        (IpcRequest::ServeActions, ClientRole::Compositor) => {
            session.serving = Some(broker.actions().open_link());
            IpcResponse::Ok
        }
        (IpcRequest::PublishVoiceState(voice), role) => {
            let resp = broker
                .publish_voice_state(role, voice, session.listening)
                .await;
            if resp == IpcResponse::Ok {
                session.listening = voice == VoiceState::Listening;
            }
            resp
        }
        (IpcRequest::PublishChatPresence(chat), role) => {
            let owner = *session.chat.get_or_insert_with(Owner::unique);
            broker.publish_chat_presence(role, chat, owner).await
        }
        (
            IpcRequest::ShowOffers {
                question,
                chat,
                typed,
            },
            ClientRole::Shell,
        ) => {
            let shown = ShownQuestion {
                token: question,
                chat,
                typed,
            };
            match broker.show_offers(shown).await {
                Ok(panel) => {
                    session.confirming = Some(panel);
                    IpcResponse::Ok
                }
                Err(why) => denied(why),
            }
        }
        (IpcRequest::EndChat, ClientRole::Shell) => session.confirming.as_ref().map_or_else(
            || denied("no question is shown on this connection"),
            |panel| {
                panel.end_chat();
                IpcResponse::Ok
            },
        ),
        (
            IpcRequest::AnswerOffer {
                id,
                shown,
                decision,
            },
            ClientRole::Shell,
        ) => match &session.confirming {
            Some(panel) => {
                IpcResponse::Action(broker.answer_offer(panel, id, &shown, decision).await)
            }
            None => denied("nothing was offered on this connection"),
        },
        (IpcRequest::AskUser { question, call }, role) => {
            if session.asking.is_some() {
                denied("this connection is already waiting for a decision")
            } else {
                match broker.ask_user(role, &question, call).await {
                    Ok(asking) => {
                        session.asking = Some(asking);
                        return None;
                    }
                    Err(why) => IpcResponse::Action(Err(why)),
                }
            }
        }
        (req, role) => broker.handle_request(role, req).await,
    };
    Some(response)
}

/// The user's decision this connection waits for; never resolves on one that does not wait.
async fn next_decision(asking: &mut Option<Asking>) -> IpcResponse {
    let approved = match asking {
        Some(asking) => asking.decision().await,
        None => std::future::pending().await,
    };
    IpcResponse::Decision(match approved {
        Some(Proposal::WorkshopCall(call)) => Some(Box::new(call)),
        Some(
            Proposal::TerminalCommand(_)
            | Proposal::OpenDocument(_)
            | Proposal::SystemReport(_)
            | Proposal::StartScene(_)
            | Proposal::SaveScene(_)
            | Proposal::EndProgram(_),
        )
        | None => None,
    })
}

/// What to tell the chat panel next; never resolves on any other connection.
async fn next_offer(confirming: &mut Option<ConfirmingPanel>) -> Option<SupervisorEvent> {
    match confirming {
        Some(panel) => panel.next().await,
        None => std::future::pending().await,
    }
}

/// The next action for this connection; never resolves on one that does not serve actions.
async fn next_action(serving: &mut Option<ServingLink>) -> Option<SupervisorEvent> {
    match serving {
        Some(link) => link.next().await,
        None => std::future::pending().await,
    }
}

/// What this connection is told without having asked just now: an action to carry out, an offer
/// to show, or the user's decision. Safe to drop and call again.
async fn next_message(session: &mut ClientSession) -> SupervisorEvent {
    loop {
        tokio::select! {
            action = next_action(&mut session.serving) => match action {
                Some(request) => return request,
                // A newer connection took over.
                None => session.serving = None,
            },
            offer = next_offer(&mut session.confirming) => match offer {
                Some(event) => return event,
                // Blackout or a newer question ended this one.
                None => session.confirming = None,
            },
            decision = next_decision(&mut session.asking) => {
                session.asking = None;
                return SupervisorEvent::Response(decision);
            }
        }
    }
}

async fn handle_client(stream: UnixStream, broker: SupervisorBroker, binding: ConnectionBinding) {
    let (listening, chat) = serve_client(stream, &broker, binding).await;
    if listening {
        broker.voice_publisher_gone().await;
    }
    if let Some(chat) = chat {
        broker.chat_publisher_gone(chat).await;
    }
}

/// Serves one connection to its end. Returns whether it left the voice state at `Listening`, and
/// its name if it said what the chat does.
async fn serve_client(
    stream: UnixStream,
    broker: &SupervisorBroker,
    binding: ConnectionBinding,
) -> (bool, Option<Owner>) {
    let peer_pid = stream.peer_cred().ok().and_then(|cred| cred.pid());
    let mut session = ClientSession::new(binding, peer_pid);
    let (read_half, mut write_half) = stream.into_split();
    // Partial frames persist across `select!` iterations (cancel-safe), see
    // `BoundedLineReader`.
    let mut reader = BoundedLineReader::new(read_half, MAX_IPC_FRAME_BYTES);

    let mut delta_rx = broker.subscribe_deltas();
    let mut privacy_rx = broker.subscribe_privacy_active();
    // Blackout epoch at connect: any later blackout start severs blocked roles, even if it
    // already ended by the time this task looks (e.g. while it was stuck in a slow send).
    let mut seen_epoch = *privacy_rx.borrow_and_update();

    // An assigned helper's role is in force before `Hello`, so a blackout that began between
    // the spawn check and this task starting must cut it now. (Public connections are `Cli`
    // only until `Hello`, and a lock screen legitimately connects during a blackout, so they
    // are handled by the `Hello`/`Subscribe` checks instead.)
    if matches!(session.binding, ConnectionBinding::Assigned(_)) && broker.is_privacy_active().await
    {
        let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
        return (false, None);
    }

    loop {
        tokio::select! {
            changed = privacy_rx.changed(), if session.role.blocked_in_privacy_mode() => {
                if changed.is_err() {
                    break;
                }
                if blackout_started_since(seen_epoch, *privacy_rx.borrow()) {
                    debug!(role = ?session.role, "severing client socket due to Privacy Blackout");
                    let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
                    break;
                }
            }
            delta = delta_rx.recv(), if session.subscribed => {
                match delta {
                    Ok(d) => {
                        let epoch_now = *privacy_rx.borrow();
                        if session.role.blocked_in_privacy_mode()
                            && (must_sever_before_delta(&d, seen_epoch, epoch_now)
                                || broker.is_privacy_active().await)
                        {
                            let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
                            break;
                        }
                        if send_event(&mut write_half, &SupervisorEvent::Delta(d.for_role(session.role))).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(skipped, role = ?session.role, "IPC subscriber lagged; dropping skipped deltas");
                        // Skipped deltas could have included a blackout: fail closed.
                        if session.role.blocked_in_privacy_mode() {
                            let _ = send_event(&mut write_half, &SupervisorEvent::PrivacyBlackoutDisconnect).await;
                            break;
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
            message = next_message(&mut session) => {
                if send_event(&mut write_half, &message).await.is_err() {
                    break;
                }
            }
            read_res = reader.read_line() => {
                match read_res {
                    Ok(None) => break,
                    Ok(Some(line)) => {
                        let was_identified = session.hello_done;
                        if matches!(
                            dispatch_incoming_line(&line, &mut session, broker, &mut write_half).await,
                            ClientControl::Disconnect
                        ) {
                            break;
                        }
                        if !was_identified && session.hello_done {
                            // Re-baseline at Hello: a blackout that started AND ended before the
                            // client identified itself must not sever it (one active at Hello
                            // time was already rejected by the Hello handler).
                            seen_epoch = *privacy_rx.borrow_and_update();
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
    (session.listening, session.chat)
}
