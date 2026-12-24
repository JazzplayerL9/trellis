//! AI actions through a real supervisor socket: who may ask, when it is refused, what is
//! logged, and that every way of not getting an answer ends in one. The compositor's side is
//! played by the test; `trellis-ai`'s `desktop_actions_e2e` uses the real one.

use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::ai_actions::{ACTION_LOG_FILE, LoggedResult};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionLogEntry, ActionReport, ActionRequest, ActionResult,
    AudioState, CURRENT_PROTOCOL_VERSION, ClientRole, DesktopAction, IpcRequest, IpcResponse,
    PrivacyState, PrivacyTrigger, SupervisorEvent, TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn send(&mut self, request: &IpcRequest) -> TestResult {
        self.writer
            .write_all(encode_frame(request)?.as_bytes())
            .await?;
        Ok(())
    }

    async fn event(&mut self) -> Result<SupervisorEvent, AnyError> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line);
        if tokio::time::timeout(Duration::from_secs(10), read).await?? == 0 {
            return Err("closed".into());
        }
        Ok(decode_frame(&line)?)
    }

    async fn ask(&mut self, request: &IpcRequest) -> Result<SupervisorEvent, AnyError> {
        self.send(request).await?;
        self.event().await
    }

    async fn act(&mut self, request: &IpcRequest) -> Result<ActionResult, AnyError> {
        match self.ask(request).await? {
            SupervisorEvent::Response(IpcResponse::Action(outcome)) => Ok(outcome),
            other => Err(format!("not an action result: {other:?}").into()),
        }
    }

    /// As the compositor: the next action to carry out.
    async fn next_action(&mut self) -> Result<ActionRequest, AnyError> {
        loop {
            if let SupervisorEvent::Action(request) = self.event().await? {
                return Ok(request);
            }
        }
    }

    async fn answer(&mut self, id: u64, outcome: ActionResult) -> TestResult {
        self.send(&IpcRequest::AnswerAction { id, outcome }).await
    }
}

struct Session {
    dir: PathBuf,
    socket: PathBuf,
    broker: SupervisorBroker,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Session {
    fn start(name: &str) -> Result<Self, AnyError> {
        let dir =
            std::env::temp_dir().join(format!("trellis-supact-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let socket = dir.join("run/supervisor.sock");
        let broker = SupervisorBroker::new(TrellisConfig::default())
            .with_actions(ActionDesk::with_log(ActionLog::new(dir.join("ai"))));
        let me = std::env::current_exe()?;
        let verifier = RoleVerifier::with_exe_policy(move |_, exe| exe == me);
        let serving = serve_with_verifier(
            bind_socket(&socket)?,
            socket.clone(),
            broker.clone(),
            verifier,
        );
        let task = tokio::spawn(async move {
            let _ = serving.await;
        });
        Ok(Self {
            dir,
            socket,
            broker,
            task,
        })
    }

    async fn connect(&self, role: ClientRole) -> Result<Client, AnyError> {
        let (read, writer) = UnixStream::connect(&self.socket).await?.into_split();
        let mut client = Client {
            reader: BufReader::new(read),
            writer,
        };
        let hello = IpcRequest::Hello {
            role,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        };
        assert_eq!(client.ask(&hello).await?, ok());
        Ok(client)
    }

    async fn compositor(&self) -> Result<Client, AnyError> {
        let mut client = self.connect(ClientRole::Compositor).await?;
        assert_eq!(client.ask(&IpcRequest::ServeActions).await?, ok());
        Ok(client)
    }

    fn log(&self) -> Result<Vec<ActionLogEntry>, AnyError> {
        match std::fs::read_to_string(self.dir.join("ai").join(ACTION_LOG_FILE)) {
            Ok(text) => Ok(text
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }
}

const fn ok() -> SupervisorEvent {
    SupervisorEvent::Response(IpcResponse::Ok)
}

const FOCUS: DesktopAction = DesktopAction::FocusWindow { window_id: 4 };
const BACK: DesktopAction = DesktopAction::FocusWindow { window_id: 2 };

fn report(summary: &str, undo: Option<DesktopAction>) -> ActionReport {
    ActionReport {
        summary: summary.to_owned(),
        undo,
    }
}

fn code(outcome: &ActionResult) -> Option<ActionErrorCode> {
    outcome.as_ref().err().map(|e| e.code)
}

#[tokio::test]
async fn an_action_goes_there_and_back_and_can_be_undone() -> TestResult {
    let session = Session::start("roundtrip")?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;

    ai.send(&IpcRequest::PerformAction(FOCUS)).await?;
    let request = comp.next_action().await?;
    assert_eq!(request.action, FOCUS);
    // An answer to something else is not this one's answer.
    comp.answer(request.id + 1, Ok(report("Wrong.", None)))
        .await?;
    comp.answer(request.id, Ok(report("Focused.", Some(BACK))))
        .await?;
    // The way back stays in the supervisor.
    assert_eq!(
        ai.event().await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(report("Focused.", None))))
    );

    ai.send(&IpcRequest::UndoAction).await?;
    let request = comp.next_action().await?;
    assert_eq!(request.action, BACK);
    comp.answer(request.id, Ok(report("Back.", Some(FOCUS))))
        .await?;
    assert!(matches!(
        ai.event().await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));
    // Undoing is not itself something to undo.
    let again = ai.act(&IpcRequest::UndoAction).await?;
    assert_eq!(code(&again), Some(ActionErrorCode::NothingToUndo));

    let log = session.log()?;
    let seen: Vec<_> = log
        .iter()
        .map(|e| (e.undo, e.action.clone(), e.result.clone()))
        .collect();
    let done = |text: &str| LoggedResult::Done(text.to_owned());
    assert_eq!(
        seen,
        [
            (false, FOCUS, done("Focused.")),
            (true, BACK, done("Back."))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn only_the_action_role_may_ask_and_only_the_compositor_may_serve() -> TestResult {
    let session = Session::start("roles")?;
    let mut comp = session.compositor().await?;
    for role in [
        ClientRole::Cli,
        ClientRole::AiAgent,
        ClientRole::ExternalMcp,
        ClientRole::Shell,
        ClientRole::SystemDaemon,
    ] {
        let mut client = session.connect(role).await?;
        for request in [IpcRequest::PerformAction(FOCUS), IpcRequest::UndoAction] {
            let outcome = client.act(&request).await?;
            assert_eq!(code(&outcome), Some(ActionErrorCode::PermissionDenied));
        }
    }
    for role in [ClientRole::Cli, ClientRole::AiActions, ClientRole::Shell] {
        let mut client = session.connect(role).await?;
        for request in [
            IpcRequest::ServeActions,
            IpcRequest::AnswerAction {
                id: 0,
                outcome: Ok(report("Forged.", None)),
            },
        ] {
            assert!(
                matches!(
                    client.ask(&request).await?,
                    SupervisorEvent::Response(IpcResponse::Error { ref code, .. })
                        if code == "permission_denied"
                ),
                "{role:?} {request:?}"
            );
        }
    }
    // None of that displaced the compositor or reached it.
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&IpcRequest::PerformAction(BACK)).await?;
    assert_eq!(comp.next_action().await?.action, BACK);
    Ok(())
}

#[tokio::test]
async fn the_production_check_refuses_a_foreign_program() -> TestResult {
    let dir = std::env::temp_dir().join(format!("trellis-supact-foreign-{}", std::process::id()));
    let socket = dir.join("supervisor.sock");
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let serving = serve_with_verifier(
        bind_socket(&socket)?,
        socket.clone(),
        broker,
        RoleVerifier::default(),
    );
    let task = tokio::spawn(async move {
        let _ = serving.await;
    });
    // This test binary is neither `trellis-desktop-mcp` nor `trellis-ai`.
    let outcome = trellis_client::act(&socket, FOCUS).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::PermissionDenied));
    task.abort();
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[tokio::test]
async fn blackout_tiers_and_bad_actions_stop_at_the_supervisor() -> TestResult {
    let session = Session::start("refusals")?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let close = DesktopAction::CloseWindow { window_id: 4 };
    let secret = "Private window title";
    for (action, expected) in [
        (close.clone(), ActionErrorCode::NotAllowed),
        (
            DesktopAction::LaunchApp {
                app_id: format!("/bin/{secret}"),
            },
            ActionErrorCode::Invalid,
        ),
        (
            DesktopAction::SetBrightness { percent: 0 },
            ActionErrorCode::Invalid,
        ),
    ] {
        let outcome = ai.act(&IpcRequest::PerformAction(action)).await?;
        assert_eq!(code(&outcome), Some(expected));
    }
    let log = session.log()?;
    assert_eq!(log.len(), 3, "refusals are logged");
    assert!(!format!("{log:?}").contains(secret));

    // The user's config applies as soon as it changes.
    session
        .broker
        .apply_config_toml("[ai.actions]\nallow = [\"close\"]\n")
        .await?;
    let outcome = ai.act(&IpcRequest::PerformAction(FOCUS)).await?;
    assert_eq!(code(&outcome), Some(ActionErrorCode::NotAllowed));
    ai.send(&IpcRequest::PerformAction(close.clone())).await?;
    let request = comp.next_action().await?;
    assert_eq!(request.action, close);
    comp.answer(request.id, Ok(report("Asked.", None))).await?;
    let _ = ai.event().await?;

    let logged = session.log()?.len();
    let dark = PrivacyState {
        active: true,
        trigger: Some(PrivacyTrigger::UserHotkey),
        clipboard_masked: true,
    };
    comp.send(&IpcRequest::SetPrivacyState(dark)).await?;
    assert_eq!(
        ai.event().await?,
        SupervisorEvent::PrivacyBlackoutDisconnect,
        "an open connection is cut"
    );
    let outcome = trellis_client::act(&session.socket, close).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::PrivacyBlackout));
    assert_eq!(session.log()?.len(), logged, "a blackout leaves no trace");
    Ok(())
}

#[tokio::test]
async fn without_an_answer_the_caller_still_gets_one() -> TestResult {
    let session = Session::start("noanswer")?;
    // No compositor, then one from before actions existed.
    let outcome = trellis_client::act(&session.socket, FOCUS).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::Unsupported));
    let old = session.connect(ClientRole::Compositor).await?;
    let outcome = trellis_client::act(&session.socket, FOCUS).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::Unsupported));
    drop(old);

    // One that hangs, then one that dies halfway.
    let mut comp = session.compositor().await?;
    let outcome = trellis_client::act(&session.socket, FOCUS).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::TimedOut));
    let late = comp.next_action().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&IpcRequest::PerformAction(BACK)).await?;
    let request = comp.next_action().await?;
    comp.answer(late.id, Ok(report("Late.", None))).await?;
    assert_eq!(request.action, BACK);
    drop(comp);
    let SupervisorEvent::Response(IpcResponse::Action(outcome)) = ai.event().await? else {
        return Err("no action result".into());
    };
    assert_eq!(code(&outcome), Some(ActionErrorCode::Failed));
    Ok(())
}

#[tokio::test]
async fn a_refused_undo_can_be_tried_again_and_volume_goes_back() -> TestResult {
    let session = Session::start("undo")?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let audio = AudioState {
        default_sink_name: Some("Speakers".to_owned()),
        sink_volume_pct: 35,
        sink_muted: true,
        ..AudioState::default()
    };
    comp.send(&IpcRequest::PublishAudioState(audio)).await?;
    assert_eq!(comp.event().await?, ok());

    let louder = DesktopAction::SetVolume {
        percent: 80,
        muted: false,
    };
    let restored = DesktopAction::SetVolume {
        percent: 35,
        muted: true,
    };
    ai.send(&IpcRequest::PerformAction(louder)).await?;
    let request = comp.next_action().await?;
    comp.answer(request.id, Ok(report("80%.", None))).await?;
    let _ = ai.event().await?;

    ai.send(&IpcRequest::UndoAction).await?;
    let request = comp.next_action().await?;
    assert_eq!(request.action, restored);
    let locked = ActionError::new(ActionErrorCode::Locked, "Locked.");
    comp.answer(request.id, Err(locked)).await?;
    let _ = ai.event().await?;
    ai.send(&IpcRequest::UndoAction).await?;
    let request = comp.next_action().await?;
    assert_eq!(request.action, restored, "still there after a refusal");
    comp.answer(request.id, Ok(report("35%.", None))).await?;
    let _ = ai.event().await?;
    let outcome = ai.act(&IpcRequest::UndoAction).await?;
    assert_eq!(code(&outcome), Some(ActionErrorCode::NothingToUndo));
    Ok(())
}
