//! Asking the desktop to do something ([`act`]) to put the last thing back
//! ([`undo`]), and asking the user about a step of a workshop chat ([`ask_user`]).
//!
//! Each call is one connection that identifies itself as
//! [`ClientRole::AiActions`]. The supervisor checks that
//! the calling program is one of Trellis's own, so this only works from `trellis-desktop-mcp`,
//! `trellis-workbench-mcp` and `trellis-ai`. Every failure, the supervisor missing included, comes back as an
//! [`ActionError`] whose sentence can be shown to the model as it is.

use std::path::Path;
use std::time::Duration;

use trellis_proto::confirm::OFFER_LIFETIME;
use trellis_proto::documents::OpenRequest;
use trellis_proto::system_report::ReportKind;
use trellis_proto::workshop_call::WorkshopCall;
use trellis_proto::{
    ActionError, ActionErrorCode, ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole,
    DesktopAction, IpcRequest, IpcResponse, SupervisorEvent,
};

use crate::{ClientError, converse};

/// How long an action may take, waiting behind others included.
pub const ACT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a web lookup may take. The supervisor ends it first; this is for one that hangs.
const LOOKUP_TIMEOUT: Duration = Duration::from_mins(3);

/// How long to wait for the user's decision. The supervisor ends the wait first; this is for
/// one that hangs.
const DECISION_TIMEOUT: Duration = OFFER_LIFETIME.saturating_add(ACT_TIMEOUT);

/// Asks the supervisor at `socket` to carry out `action`.
///
/// # Errors
/// The refusal or failure, as a sentence saying what to do instead.
pub async fn act(socket: &Path, action: DesktopAction) -> ActionResult {
    request(socket, IpcRequest::PerformAction(action)).await
}

/// Asks the supervisor at `socket` to undo the last reversible action.
///
/// # Errors
/// As for [`act`]; [`ActionErrorCode::NothingToUndo`] when there is none.
pub async fn undo(socket: &Path) -> ActionResult {
    request(socket, IpcRequest::UndoAction).await
}

/// Asks the supervisor at `socket` to show the user `command`, proposed while answering
/// `question` ([`trellis_proto::terminal_command`]). Success means shown, not approved.
///
/// # Errors
/// As for [`act`].
pub async fn propose(socket: &Path, question: String, command: String) -> ActionResult {
    request(socket, IpcRequest::ProposeCommand { question, command }).await
}

/// Asks the supervisor at `socket` to open `what` while answering `question`
/// (empty: none). Success means open, or that the user is asked; the summary says which.
///
/// # Errors
/// As for [`act`].
pub async fn open_document(socket: &Path, question: String, what: OpenRequest) -> ActionResult {
    request(socket, IpcRequest::OpenDocument { question, what }).await
}

/// Asks the supervisor at `socket` to start `scene` while answering `question` (empty: none).
/// Success means started, or that the user is asked; the summary says which.
///
/// # Errors
/// As for [`act`].
pub async fn start_scene(socket: &Path, question: String, scene: String) -> ActionResult {
    request(socket, IpcRequest::StartScene { question, scene }).await
}

/// Asks the supervisor at `socket` to save what is open as a scene called `name`, while answering
/// `question`. Success means that the user is asked.
///
/// # Errors
/// As for [`act`].
pub async fn save_scene(socket: &Path, question: String, name: String) -> ActionResult {
    request(socket, IpcRequest::SaveScene { question, name }).await
}

/// Asks the supervisor at `socket` to look up on the web what the user typed for `question`, and
/// waits. The summary is what was found, marked as text from strangers. See
/// [`trellis_proto::web`].
///
/// # Errors
/// As for [`act`].
pub async fn web_lookup(socket: &Path, question: String) -> ActionResult {
    request_for(socket, IpcRequest::WebLookup { question }, LOOKUP_TIMEOUT).await
}

/// Asks the supervisor at `socket` about the machine, and waits for the user to agree.
///
/// It is while answering `question`. The summary is the text they read. `service` is the number of
/// a service in the last list, for its log. See [`trellis_proto::system_report`].
///
/// # Errors
/// As for [`act`], also if they did not agree.
pub async fn system_report(
    socket: &Path,
    question: String,
    about: ReportKind,
    service: Option<usize>,
) -> ActionResult {
    let request = IpcRequest::ReportSystem {
        question,
        about,
        service,
    };
    request_for(socket, request, DECISION_TIMEOUT).await
}

/// Has the supervisor at `socket` ask the user about ending process `process`, called `name`, while
/// answering `question`, and waits until it has ended or was left alone. See
/// [`trellis_proto::end_program`].
///
/// # Errors
/// As for [`act`], also if they did not agree.
pub async fn end_program(
    socket: &Path,
    question: String,
    process: u32,
    name: String,
) -> ActionResult {
    let request = IpcRequest::EndProgram {
        question,
        process,
        name,
    };
    // There may be two cards, and each yes takes a few seconds to carry out.
    let time = DECISION_TIMEOUT
        .saturating_add(ACT_TIMEOUT)
        .saturating_mul(2);
    request_for(socket, request, time).await
}

/// Asks the user, through the supervisor at `socket`, about `call`, a step of the workshop chat
/// that answers `question`, and waits.
///
/// Returns what they approved, which the caller has to compare with what it asked, or `None` if
/// they did not approve. Dropping the future withdraws the question.
///
/// # Errors
/// As for [`act`], if the user could not be asked.
pub async fn ask_user(
    socket: &Path,
    question: String,
    call: WorkshopCall,
) -> Result<Option<WorkshopCall>, ActionError> {
    let requests = [hello(), IpcRequest::AskUser { question, call }];
    let heard = converse(socket, &requests, DECISION_TIMEOUT, |event| {
        Ok(match event {
            SupervisorEvent::Response(IpcResponse::Decision(approved)) => {
                Some(Ok(approved.map(|call| *call)))
            }
            other => outcome(other).and_then(Result::err).map(Err),
        })
    });
    match heard.await {
        Ok(Some(answer)) => answer,
        Ok(None) => Err(no_session()),
        Err(ClientError::Timeout(_)) => Ok(None),
        Err(err) => Err(unreachable_desktop(&err)),
    }
}

const fn hello() -> IpcRequest {
    IpcRequest::Hello {
        role: ClientRole::AiActions,
        protocol_version: CURRENT_PROTOCOL_VERSION,
    }
}

fn no_session() -> ActionError {
    ActionError::new(
        ActionErrorCode::Unsupported,
        "No Trellis session is running, so there is nothing to act on.",
    )
}

fn unreachable_desktop(err: &ClientError) -> ActionError {
    ActionError::new(
        ActionErrorCode::Failed,
        format!("The desktop could not be reached ({err}). Tell the user."),
    )
}

async fn request(socket: &Path, request: IpcRequest) -> ActionResult {
    request_for(socket, request, ACT_TIMEOUT).await
}

async fn request_for(socket: &Path, request: IpcRequest, limit: Duration) -> ActionResult {
    match converse(socket, &[hello(), request], limit, |event| {
        Ok(outcome(event))
    })
    .await
    {
        Ok(Some(outcome)) => outcome,
        Ok(None) => Err(no_session()),
        Err(err @ ClientError::Timeout(_)) => Err(ActionError::new(
            ActionErrorCode::TimedOut,
            format!("{err}. It may still happen; call desktop_state before trying again."),
        )),
        Err(err) => Err(unreachable_desktop(&err)),
    }
}

/// What an event says about the request: `None` means "keep reading".
fn outcome(event: SupervisorEvent) -> Option<ActionResult> {
    match event {
        SupervisorEvent::Response(IpcResponse::Action(outcome)) => Some(outcome),
        SupervisorEvent::PrivacyBlackoutDisconnect => Some(Err(ActionError::blackout())),
        SupervisorEvent::Response(IpcResponse::Error { code, message }) => {
            Some(Err(match code.as_str() {
                "privacy_blackout" => ActionError::blackout(),
                // A supervisor from before actions existed knows neither the role nor the
                // request.
                "bad_frame" => ActionError::new(
                    ActionErrorCode::Unsupported,
                    "The running Trellis session is too old for AI actions. Tell the user to \
                     restart it; reading the desktop still works.",
                ),
                "role_unverified" => ActionError::new(ActionErrorCode::PermissionDenied, message),
                _ => ActionError::new(ActionErrorCode::Failed, message),
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_become_the_right_error() {
        let error = |code: &str| {
            let event = SupervisorEvent::Response(IpcResponse::Error {
                code: code.to_owned(),
                message: "m".to_owned(),
            });
            outcome(event).and_then(Result::err).map(|e| e.code)
        };
        assert_eq!(
            error("privacy_blackout"),
            Some(ActionErrorCode::PrivacyBlackout)
        );
        assert_eq!(error("bad_frame"), Some(ActionErrorCode::Unsupported));
        assert_eq!(
            error("role_unverified"),
            Some(ActionErrorCode::PermissionDenied)
        );
        assert_eq!(error("other"), Some(ActionErrorCode::Failed));
        assert_eq!(
            outcome(SupervisorEvent::PrivacyBlackoutDisconnect),
            Some(Err(ActionError::blackout()))
        );
        // The answer to Hello is not the answer to the action.
        assert_eq!(outcome(SupervisorEvent::Response(IpcResponse::Ok)), None);
    }

    #[tokio::test]
    async fn without_a_session_nothing_happens() {
        let absent = std::env::temp_dir().join("trellis-client-no-such-dir/supervisor.sock");
        let code = undo(&absent).await.err().map(|e| e.code);
        assert_eq!(code, Some(ActionErrorCode::Unsupported));
    }
}
