//! Bounded newline-delimited JSON IPC protocol for local Unix domain sockets.
//!
//! Every message sent between `trellis-supervisor`, `trellis-comp`, `trellis-shell`, and
//! future AI/MCP clients is serialized as a single UTF-8 JSON line terminated by `\n` and
//! capped at [`MAX_IPC_FRAME_BYTES`]. Enforcing a hard frame cap defends the broker against
//! runaway or malicious local clients attempting memory exhaustion.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::ai_actions::{ActionRequest, ActionResult, DesktopAction};
use crate::confirm::{Decision, Offer, Proposal};
use crate::contracts::{CURRENT_PROTOCOL_VERSION, ProtocolVersion};
use crate::documents::{DocumentRequest, OpenRequest};
use crate::error::ProtoError;
use crate::power::{AudioState, PowerState};
use crate::scene_plan::SceneRequest;
use crate::state::{PrivacyState, StateDelta, StateSnapshot, VoiceState, WmState};
use crate::terminal_command::CommandRequest;
use crate::web::WebEvent;
use crate::workshop_call::WorkshopCall;

/// Hard maximum byte length of any single IPC JSON frame (1 MiB, excluding trailing `\n`).
pub const MAX_IPC_FRAME_BYTES: usize = 1_048_576;

/// Security role declared when a client connects to `trellis-supervisor`.
///
/// The supervisor uses `ClientRole` to enforce capability boundaries—most importantly,
/// only [`ClientRole::Compositor`] is permitted to mutate [`PrivacyState`], and every
/// unverified role ([`ClientRole::AiAgent`], [`ClientRole::ExternalMcp`], and
/// [`ClientRole::Cli`], the default before `Hello`) is severed when Privacy Blackout Mode
/// engages (see [`ClientRole::blocked_in_privacy_mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClientRole {
    /// Trusted Wayland compositor (`trellis-comp`).
    Compositor,
    /// Local user interface shell (`trellis-shell` / `trellis-safe-shell`).
    Shell,
    /// Trusted local system plumbing bridge (`PipeWire`, `logind`, `UPower`, `NetworkManager`).
    SystemDaemon,
    /// Sandboxed AI agent daemon (`trellis-ai`).
    AiAgent,
    /// The desktop server an AI acts through (`trellis-desktop-mcp`), and `trellis-ai undo`:
    /// the only role that may send [`IpcRequest::PerformAction`]. Verified like the privileged
    /// roles, and severed by Privacy Blackout like the AI ones.
    AiActions,
    /// External client connected via the inbound desktop MCP server.
    ExternalMcp,
    /// Local user CLI utility (`trellisctl`).
    Cli,
}

impl ClientRole {
    /// Returns `true` if this client role must be severed and blocked during Privacy Blackout.
    ///
    /// Fail-closed: every role that is *not* verified by the supervisor (`AiAgent`,
    /// `ExternalMcp`, and `Cli`, which is also the default for clients that never send
    /// `Hello`) is severed. Otherwise any process could claim `Cli` (or skip `Hello`) and keep
    /// receiving window titles through a blackout. `AiActions` is verified, but it is the AI, so
    /// it is severed too. Only the verified local components
    /// (`Compositor`, `Shell`, `SystemDaemon`) stay connected.
    #[must_use]
    pub const fn blocked_in_privacy_mode(self) -> bool {
        matches!(
            self,
            Self::AiAgent | Self::AiActions | Self::ExternalMcp | Self::Cli
        )
    }

    /// Returns `true` if this client role is authoritative over Privacy Blackout transitions.
    #[must_use]
    pub const fn may_control_privacy(self) -> bool {
        matches!(self, Self::Compositor)
    }

    /// Returns `true` if this client role may ask for desktop actions.
    #[must_use]
    pub const fn may_request_actions(self) -> bool {
        matches!(self, Self::AiActions)
    }

    /// Returns `true` if this client role may publish system audio/power telemetry.
    #[must_use]
    pub const fn may_publish_system_telemetry(self) -> bool {
        matches!(self, Self::Compositor | Self::SystemDaemon)
    }
}

/// Request sent from an IPC client to `trellis-supervisor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", content = "data", rename_all = "snake_case")]
pub enum IpcRequest {
    /// Identify the connecting client's role and protocol version before subscribing or
    /// issuing commands.
    Hello {
        /// Security role claimed by the client.
        role: ClientRole,
        /// Wire protocol version spoken by the client (defaults to [`CURRENT_PROTOCOL_VERSION`]).
        #[serde(default = "default_protocol_version")]
        protocol_version: ProtocolVersion,
    },
    /// Request the current complete [`StateSnapshot`].
    GetSnapshot,
    /// Subscribe to live [`StateDelta`] broadcasts on this socket.
    Subscribe,
    /// Publish an updated [`WmState`] (compositor role only).
    PublishWmState(WmState),
    /// Publish an authoritative [`PrivacyState`] transition (compositor role only).
    SetPrivacyState(PrivacyState),
    /// Publish updated `PipeWire` audio state (compositor or system daemon only).
    PublishAudioState(AudioState),
    /// Publish updated `UPower` / power-profile state (compositor or system daemon only).
    PublishPowerState(PowerState),
    /// Offer to carry out [`crate::SupervisorEvent::Action`] requests on this connection
    /// (compositor role only). Added in protocol 0.1.2; an older supervisor answers
    /// `bad_frame` and carries on, so the compositor may always send it.
    ServeActions,
    /// How an action the supervisor handed over ended (compositor role only).
    AnswerAction {
        /// The [`ActionRequest::id`] being answered.
        id: u64,
        /// The result.
        outcome: ActionResult,
    },
    /// Do something on the desktop ([`ClientRole::AiActions`] only); answered with
    /// [`IpcResponse::Action`].
    PerformAction(DesktopAction),
    /// Put the last reversible action back ([`ClientRole::AiActions`] only); answered with
    /// [`IpcResponse::Action`].
    UndoAction,
    /// Publish whether the user is being listened to (shell role only): `Listening`, or `Off`.
    /// Refused with `privacy_blackout` during Privacy Blackout. Ending the connection means
    /// `Off`. Added in protocol 0.1.4.
    PublishVoiceState(VoiceState),
    /// Publish what the AI chat does while its window is closed (shell role only). Refused with
    /// `privacy_blackout` or `session_locked` while either is on; both take back what was
    /// published, and so does the end of the connection. Added in protocol 0.1.8.
    PublishChatPresence(crate::chat_presence::ChatPresence),
    /// Show the user a command to approve ([`ClientRole::AiActions`] only); answered with
    /// [`IpcResponse::Action`] once it is shown or refused, not when the user decides. Added in
    /// protocol 0.1.3, like the next two. See [`crate::confirm`].
    ProposeCommand {
        /// The token of the question this belongs to.
        question: String,
        /// The command line.
        command: String,
    },
    /// Open a document or a folder ([`ClientRole::AiActions`] only); answered with [`IpcResponse::Action`]
    /// once it is open, refused, or the user is asked, not when they decide. See
    /// [`crate::documents`].
    OpenDocument {
        /// The token of the question this belongs to; empty outside the chat panel, where the
        /// user cannot be asked.
        question: String,
        /// What to open, and with what.
        what: OpenRequest,
    },
    /// Start a scene ([`ClientRole::AiActions`] only); answered like [`Self::OpenDocument`]. See
    /// [`crate::scene_plan`].
    StartScene {
        /// As for [`Self::OpenDocument`].
        question: String,
        /// The scene's id.
        scene: String,
    },
    /// Save what is open as a scene ([`ClientRole::AiActions`] only); answered like
    /// [`Self::OpenDocument`]. The user is asked each time. See [`crate::scene_plan`].
    SaveScene {
        /// As for [`Self::OpenDocument`].
        question: String,
        /// What to call it.
        name: String,
    },
    /// Ask the user about one step of a workshop chat ([`ClientRole::AiActions`] only). Answered
    /// with [`IpcResponse::Decision`] once the user decided or can no longer, or at once with
    /// [`IpcResponse::Action`] and the reason if it cannot be shown. Closing the connection
    /// withdraws it. Added in protocol 0.1.5.
    AskUser {
        /// The token of the question this belongs to.
        question: String,
        /// The step.
        call: WorkshopCall,
    },
    /// Show what is proposed for this question on this connection, until it closes
    /// ([`ClientRole::Shell`] only: the chat panel).
    ShowOffers {
        /// The token of the question the panel is showing.
        question: String,
        /// A token for the conversation the question is part of, made like the question's. What
        /// the user allows "for this chat" holds for questions with the same one. Without it
        /// nothing can be allowed for longer than once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<String>,
        /// What of the user's messages a web lookup for this question may use, the question
        /// itself first: see [`crate::web`]. Empty if that one was not typed. Added in protocol
        /// 0.1.7, like [`Self::WebLookup`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        typed: Vec<String>,
    },
    /// Look something up on the web for the user ([`ClientRole::AiActions`] only); answered with
    /// [`IpcResponse::Action`] when it is done, which may take minutes. It says for which
    /// question and nothing else: what is looked up is in [`Self::ShowOffers`].
    WebLookup {
        /// The token of the question.
        question: String,
    },
    /// The conversation is over although its question goes on: what the user allowed for it ends
    /// ([`ClientRole::Shell`] only, on the connection that sent [`Self::ShowOffers`]). Added in
    /// protocol 0.1.6, together with `chat` there and `decision` in [`Self::AnswerOffer`].
    EndChat,
    /// Tell the AI about the machine, once the user has read the answer and agreed
    /// ([`crate::system_report`]). From [`ClientRole::AiActions`]; the answer,
    /// [`IpcResponse::Action`], comes after the decision.
    ReportSystem {
        /// The token of the question being answered.
        question: String,
        /// What about.
        about: crate::system_report::ReportKind,
        /// For [`Log`](crate::system_report::ReportKind::Log): the number of the service in the
        /// last list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service: Option<usize>,
    },
    /// End one process, once the user has agreed, and by force only after they agreed to that as
    /// well ([`crate::end_program`]). From [`ClientRole::AiActions`]; the answer,
    /// [`IpcResponse::Action`], comes when it has ended or was left alone.
    EndProgram {
        /// The token of the question being answered.
        question: String,
        /// Its number.
        process: u32,
        /// Its name, which has to fit.
        name: String,
    },
    /// The user's decision about a [`SupervisorEvent::Offer`], on the connection it was
    /// sent to; answered with [`IpcResponse::Action`].
    AnswerOffer {
        /// [`Offer::id`].
        id: u64,
        /// Exactly what was shown.
        shown: Proposal,
        /// What the user decided.
        decision: Decision,
    },
    /// Validate a candidate TOML string without applying it, returning ok or exact error.
    ValidateConfigToml {
        /// Raw candidate TOML document.
        toml: String,
    },
    /// Request the JSON Schema for [`crate::TrellisConfig`].
    GetConfigSchema,
    /// Liveness ping for watchdogs and clients.
    Ping,
}

/// Direct reply from `trellis-supervisor` to an [`IpcRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum IpcResponse {
    /// Request succeeded without an extra payload.
    Ok,
    /// Liveness reply to [`IpcRequest::Ping`].
    Pong,
    /// Full State Graph snapshot in reply to [`IpcRequest::GetSnapshot`].
    Snapshot(Box<StateSnapshot>),
    /// JSON Schema string in reply to [`IpcRequest::GetConfigSchema`].
    ConfigSchema(String),
    /// How a [`IpcRequest::PerformAction`], [`IpcRequest::UndoAction`],
    /// [`IpcRequest::ProposeCommand`] or [`IpcRequest::AnswerOffer`] ended.
    Action(ActionResult),
    /// What the user approved in answer to [`IpcRequest::AskUser`]. `None` if they said no, did
    /// not decide in time or were not there any more, without saying which.
    Decision(Option<Box<WorkshopCall>>),
    /// Request was rejected due to validation failure, wrong role, or Privacy Blackout.
    Error {
        /// Machine-readable error category (e.g., `"permission_denied"`, `"privacy_blackout"`).
        code: String,
        /// Human- and AI-readable explanation.
        message: String,
    },
}

/// Outbound envelope sent from `trellis-supervisor` to connected clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "envelope", content = "body", rename_all = "snake_case")]
pub enum SupervisorEvent {
    /// Direct reply to a client's request.
    Response(IpcResponse),
    /// Asynchronous State Graph delta pushed to subscribed clients.
    Delta(StateDelta),
    /// An action for the compositor to carry out and answer with [`IpcRequest::AnswerAction`].
    /// Sent only to a connection that sent [`IpcRequest::ServeActions`].
    Action(ActionRequest),
    /// A command the user approved, for the compositor to run in a new terminal and answer like
    /// an action. Sent like [`Self::Action`].
    RunCommand(CommandRequest),
    /// Look at a document or open it. Sent and answered like [`Self::Action`].
    Document(DocumentRequest),
    /// Look at a scene or start it. Sent and answered like [`Self::Action`].
    Scene(SceneRequest),
    /// Something for the user to decide. Sent only to a connection that sent
    /// [`IpcRequest::ShowOffers`].
    Offer(Offer),
    /// The offer with this id can no longer be answered: stop showing it.
    OfferGone(u64),
    /// The AI opened the document with this name. Sent like [`Self::Offer`], to the panel that
    /// shows a question at that moment, whichever AI it was.
    DocumentOpened {
        /// The file's name, without its folder.
        name: String,
    },
    /// What a web lookup is doing. Sent like [`Self::Offer`].
    Web(WebEvent),
    /// Notice sent immediately before the supervisor disconnects a client due to Privacy Blackout.
    PrivacyBlackoutDisconnect,
}

const fn default_protocol_version() -> ProtocolVersion {
    CURRENT_PROTOCOL_VERSION
}

/// Encodes a serializable message into a newline-terminated JSON frame, enforcing
/// [`MAX_IPC_FRAME_BYTES`].
///
/// # Errors
/// Returns [`ProtoError::JsonCodec`] if serialization fails or [`ProtoError::FrameTooLarge`]
/// if the serialized payload exceeds [`MAX_IPC_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(value: &T) -> Result<String, ProtoError> {
    encode_frame_with_limit(value, MAX_IPC_FRAME_BYTES)
}

/// Encodes a serializable message into a newline-terminated JSON frame, enforcing an
/// explicit `max_bytes` ceiling.
///
/// # Errors
/// Returns [`ProtoError::JsonCodec`] if serialization fails or [`ProtoError::FrameTooLarge`]
/// if the serialized payload exceeds `max_bytes`.
pub fn encode_frame_with_limit<T: Serialize>(
    value: &T,
    max_bytes: usize,
) -> Result<String, ProtoError> {
    let mut json = serde_json::to_string(value)?;
    if json.len() > max_bytes {
        return Err(ProtoError::FrameTooLarge {
            size: json.len(),
            max: max_bytes,
        });
    }
    json.push('\n');
    Ok(json)
}

/// Decodes a single newline-delimited JSON frame, enforcing [`MAX_IPC_FRAME_BYTES`].
///
/// # Errors
/// Returns [`ProtoError::FrameTooLarge`] if `raw_line` exceeds [`MAX_IPC_FRAME_BYTES`],
/// [`ProtoError::EmptyFrame`] if the trimmed line is empty, or [`ProtoError::JsonCodec`]
/// if the payload is not valid JSON for `T`.
pub fn decode_frame<T: DeserializeOwned>(raw_line: &str) -> Result<T, ProtoError> {
    decode_frame_with_limit(raw_line, MAX_IPC_FRAME_BYTES)
}

/// Decodes a single newline-delimited JSON frame, enforcing an explicit `max_bytes` ceiling.
///
/// # Errors
/// Returns [`ProtoError::FrameTooLarge`] if `raw_line` exceeds `max_bytes`,
/// [`ProtoError::EmptyFrame`] if the trimmed line is empty, or [`ProtoError::JsonCodec`]
/// if the payload is not valid JSON for `T`.
pub fn decode_frame_with_limit<T: DeserializeOwned>(
    raw_line: &str,
    max_bytes: usize,
) -> Result<T, ProtoError> {
    let trimmed = raw_line.trim_end_matches(['\r', '\n']);
    if trimmed.len() > max_bytes {
        return Err(ProtoError::FrameTooLarge {
            size: trimmed.len(),
            max: max_bytes,
        });
    }
    if trimmed.trim().is_empty() {
        return Err(ProtoError::EmptyFrame);
    }
    Ok(serde_json::from_str(trimmed)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_role_privacy_permissions_are_strict() {
        assert!(ClientRole::Compositor.may_control_privacy());
        assert!(!ClientRole::Shell.may_control_privacy());
        assert!(!ClientRole::SystemDaemon.may_control_privacy());
        assert!(!ClientRole::AiAgent.may_control_privacy());
        assert!(!ClientRole::ExternalMcp.may_control_privacy());
        assert!(!ClientRole::Cli.may_control_privacy());

        assert!(ClientRole::Compositor.may_publish_system_telemetry());
        assert!(ClientRole::SystemDaemon.may_publish_system_telemetry());
        assert!(!ClientRole::Shell.may_publish_system_telemetry());
        assert!(!ClientRole::AiAgent.may_publish_system_telemetry());
        assert!(!ClientRole::ExternalMcp.may_publish_system_telemetry());
        assert!(!ClientRole::Cli.may_publish_system_telemetry());

        assert!(ClientRole::AiActions.blocked_in_privacy_mode());
        assert!(!ClientRole::AiActions.may_control_privacy());
        assert!(!ClientRole::AiActions.may_publish_system_telemetry());
        assert!(ClientRole::AiActions.may_request_actions());
        for role in [
            ClientRole::Compositor,
            ClientRole::Shell,
            ClientRole::SystemDaemon,
            ClientRole::AiAgent,
            ClientRole::ExternalMcp,
            ClientRole::Cli,
        ] {
            assert!(!role.may_request_actions(), "{role:?}");
        }

        assert!(ClientRole::AiAgent.blocked_in_privacy_mode());
        assert!(ClientRole::ExternalMcp.blocked_in_privacy_mode());
        assert!(!ClientRole::Compositor.blocked_in_privacy_mode());
        assert!(!ClientRole::Shell.blocked_in_privacy_mode());
        assert!(!ClientRole::SystemDaemon.blocked_in_privacy_mode());
        assert!(
            ClientRole::Cli.blocked_in_privacy_mode(),
            "unverified/default role is severed"
        );
    }

    #[test]
    fn ipc_frame_roundtrip_and_newline_termination() -> Result<(), ProtoError> {
        let req = IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        };
        let encoded = encode_frame(&req)?;
        assert!(encoded.ends_with('\n'));
        let decoded: IpcRequest = decode_frame(&encoded)?;
        assert_eq!(req, decoded);
        Ok(())
    }

    #[test]
    fn ipc_rejects_empty_malformed_and_oversized_frames() {
        assert!(matches!(
            decode_frame::<IpcRequest>(""),
            Err(ProtoError::EmptyFrame)
        ));
        assert!(matches!(
            decode_frame::<IpcRequest>("   \r\n"),
            Err(ProtoError::EmptyFrame)
        ));
        assert!(matches!(
            decode_frame::<IpcRequest>("{not valid json"),
            Err(ProtoError::JsonCodec(_))
        ));

        let over_small_limit = IpcRequest::ValidateConfigToml {
            toml: "x".repeat(64),
        };
        assert!(matches!(
            encode_frame_with_limit(&over_small_limit, 32),
            Err(ProtoError::FrameTooLarge { .. })
        ));
        assert!(matches!(
            decode_frame_with_limit::<IpcRequest>(&"a".repeat(33), 32),
            Err(ProtoError::FrameTooLarge { .. })
        ));

        #[cfg(not(miri))]
        {
            let huge_payload = "x".repeat(MAX_IPC_FRAME_BYTES + 1);
            let huge_req = IpcRequest::ValidateConfigToml { toml: huge_payload };
            assert!(matches!(
                encode_frame(&huge_req),
                Err(ProtoError::FrameTooLarge { .. })
            ));

            let huge_line = "a".repeat(MAX_IPC_FRAME_BYTES + 1);
            assert!(matches!(
                decode_frame::<IpcRequest>(&huge_line),
                Err(ProtoError::FrameTooLarge { .. })
            ));
        }
    }
}
