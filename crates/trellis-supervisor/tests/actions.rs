//! AI actions through a real supervisor socket: who may ask, when it is refused, what is
//! logged, and that every way of not getting an answer ends in one. The compositor's side is
//! played by the test; `trellis-ai`'s `desktop_actions_e2e` uses the real one.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::ai_actions::{
    ACTION_LOG_FILE, LoggedResult, REFUSAL_LOG_FILE, TagView, UNKNOWN_NAME, WindowMove,
};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionGroup, ActionLogEntry, ActionReport, ActionRequest,
    ActionResult, AudioState, CURRENT_PROTOCOL_VERSION, ClientRole, DesktopAction, IpcRequest,
    IpcResponse, PrivacyState, PrivacyTrigger, Rect, SupervisorEvent, TrellisConfig,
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

    /// As the compositor: whether no action arrives for a while.
    async fn is_left_alone(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.next_action())
            .await
            .is_err()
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
    /// What the rate limits think the time is: it stands still unless a test moves it.
    now: Arc<Mutex<Instant>>,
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
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = Arc::clone(&now);
        let broker = SupervisorBroker::new(TrellisConfig::default()).with_actions(
            ActionDesk::with_log(ActionLog::new(dir.join("audit")))
                .with_app_dirs(vec![dir.join("applications")])
                .with_clock(move || clock.lock().map_or_else(|e| *e.into_inner(), |t| *t)),
        );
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
            now,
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

    /// The audit log: what was done, then what was refused.
    fn log(&self) -> Result<Vec<ActionLogEntry>, AnyError> {
        let mut entries = Vec::new();
        for name in [ACTION_LOG_FILE, REFUSAL_LOG_FILE] {
            match std::fs::read_to_string(self.dir.join("audit").join(name)) {
                Ok(text) => {
                    for line in text.lines() {
                        entries.push(serde_json::from_str(line)?);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(entries)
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
        document: None,
        scene: None,
        saving: None,
    }
}

const fn dark() -> PrivacyState {
    PrivacyState {
        active: true,
        trigger: Some(PrivacyTrigger::UserHotkey),
        clipboard_masked: true,
        session_locked: false,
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
        // Only undo may place a window exactly.
        (
            DesktopAction::MoveWindow(WindowMove {
                window_id: 4,
                geometry: Some(Rect::default()),
                ..WindowMove::default()
            }),
            ActionErrorCode::Invalid,
        ),
    ] {
        let outcome = ai.act(&IpcRequest::PerformAction(action)).await?;
        assert_eq!(code(&outcome), Some(expected));
    }
    let log = session.log()?;
    assert_eq!(log.len(), 4, "refusals are logged");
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
    comp.send(&IpcRequest::SetPrivacyState(dark())).await?;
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

    let louder = DesktopAction::SetVolume { percent: 80 };
    let restored = DesktopAction::SetVolume { percent: 35 };
    ai.send(&IpcRequest::PerformAction(louder)).await?;
    let request = comp.next_action().await?;
    comp.answer(request.id, Ok(report("80%.", None))).await?;
    let SupervisorEvent::Response(IpcResponse::Action(Ok(louder))) = ai.event().await? else {
        return Err("the volume was not set".into());
    };
    assert!(louder.summary.contains("muted"), "{}", louder.summary);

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

/// Actions run one at a time, and one still waiting when a blackout begins never runs.
#[tokio::test]
async fn a_blackout_stops_the_action_that_waits_its_turn() -> TestResult {
    let session = Session::start("turns")?;
    let mut comp = session.compositor().await?;
    let mut first = session.connect(ClientRole::AiActions).await?;
    let mut second = session.connect(ClientRole::AiActions).await?;
    first.send(&IpcRequest::PerformAction(FOCUS)).await?;
    let request = comp.next_action().await?;
    second.send(&IpcRequest::PerformAction(BACK)).await?;
    assert!(comp.is_left_alone().await, "two actions at once");

    comp.send(&IpcRequest::SetPrivacyState(dark())).await?;
    comp.answer(request.id, Ok(report("Done.", None))).await?;
    assert!(comp.is_left_alone().await, "acted during a blackout");
    assert_eq!(session.log()?.len(), 1, "a blackout leaves no trace");
    Ok(())
}

#[tokio::test]
async fn undo_asks_the_users_config_too() -> TestResult {
    let session = Session::start("undotier")?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&IpcRequest::PerformAction(FOCUS)).await?;
    let request = comp.next_action().await?;
    comp.answer(request.id, Ok(report("Done.", Some(BACK))))
        .await?;
    let _ = ai.event().await?;
    session
        .broker
        .apply_config_toml("[ai.actions]\nallow = []\n")
        .await?;
    let outcome = ai.act(&IpcRequest::UndoAction).await?;
    assert_eq!(code(&outcome), Some(ActionErrorCode::NotAllowed));
    Ok(())
}

#[tokio::test]
async fn neither_refusals_nor_undo_get_around_the_rate_limit() -> TestResult {
    let session = Session::start("flood")?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    // Refused each time (there is no compositor, and `close` is off), and still counted.
    let close = DesktopAction::CloseWindow { window_id: 4 };
    let mut codes = Vec::new();
    for _ in 0..8 {
        for request in [
            IpcRequest::PerformAction(FOCUS),
            IpcRequest::PerformAction(close.clone()),
            IpcRequest::UndoAction,
        ] {
            codes.push(code(&ai.act(&request).await?));
        }
    }
    let limited = Some(ActionErrorCode::RateLimited);
    assert_eq!(codes.iter().position(|c| *c == limited), Some(20));
    assert_eq!(codes.iter().filter(|c| **c == limited).count(), 4);
    let limited_lines = session
        .log()?
        .iter()
        .filter(|e| e.result == LoggedResult::Refused(ActionErrorCode::RateLimited))
        .count();
    assert_eq!(limited_lines, 1, "a flood is noted once");

    // Another connection is no way around it; waiting is.
    let outcome = trellis_client::undo(&session.socket).await;
    assert_eq!(code(&outcome), limited);
    {
        let mut now = session.now.lock().map_err(|_| "poisoned")?;
        *now += Duration::from_secs(1);
    }
    let outcome = trellis_client::undo(&session.socket).await;
    assert_eq!(code(&outcome), Some(ActionErrorCode::NothingToUndo));
    Ok(())
}

#[tokio::test]
async fn the_log_holds_no_text_the_model_chose() -> TestResult {
    let session = Session::start("names")?;
    let apps = session.dir.join("applications");
    std::fs::create_dir_all(&apps)?;
    std::fs::write(
        apps.join("known.desktop"),
        "[Desktop Entry]\nType=Application\nName=Known\nExec=known\n",
    )?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let launch = |id: &str| DesktopAction::LaunchApp {
        app_id: id.to_owned(),
    };
    let secret = "Bank-statement-Q3";
    let view = |output: &str| {
        DesktopAction::SwitchTag(TagView {
            output: Some(output.to_owned()),
            tag_mask: 1,
        })
    };
    for action in [launch("known"), launch(secret), view(secret)] {
        ai.send(&IpcRequest::PerformAction(action)).await?;
        let request = comp.next_action().await?;
        let error = ActionError::new(ActionErrorCode::NotFound, format!("No {secret}."));
        comp.answer(request.id, Err(error)).await?;
        let _ = ai.event().await?;
    }
    let logged: Vec<_> = session.log()?.into_iter().map(|e| e.action).collect();
    assert_eq!(
        logged,
        [launch("known"), launch(UNKNOWN_NAME), view(UNKNOWN_NAME)]
    );
    assert!(!format!("{:?}", session.log()?).contains("Bank"));
    Ok(())
}

/// The real program with this `trellis.toml`, killed when dropped.
struct Program {
    dir: PathBuf,
    child: std::process::Child,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Program {
    fn start(name: &str, config: &str) -> Result<Self, AnyError> {
        let dir =
            std::env::temp_dir().join(format!("trellis-supbin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("trellis.toml"), config)?;
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_trellis-supervisor"))
            .args(["--no-system-bus", "--no-pipewire", "--config"])
            .arg(dir.join("trellis.toml"))
            .arg("--socket")
            .arg(dir.join("run/supervisor.sock"))
            .env_clear()
            .env("HOME", &dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(Self { dir, child })
    }

    /// The action groups in force, once the program answers.
    async fn allowed(&self) -> Result<Vec<ActionGroup>, AnyError> {
        let socket = self.dir.join("run/supervisor.sock");
        for _ in 0..500 {
            if let Ok(trellis_client::Answer::Snapshot(state)) =
                trellis_client::query(&socket).await
            {
                return Ok(state.config.ai.actions.allow);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Err("the supervisor did not come up".into())
    }

    async fn wait_until_allowed(&self, expected: &[ActionGroup]) -> TestResult {
        for _ in 0..500 {
            if self.allowed().await? == expected {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Err(format!("never became {expected:?}").into())
    }
}

/// An edit the program cannot read may ask for less than the list in force, so nothing is
/// allowed until the file is valid again.
#[tokio::test]
async fn a_broken_edit_suspends_the_actions_until_it_is_fixed() -> TestResult {
    let program = Program::start("edit", "")?;
    assert_eq!(program.allowed().await?, ActionGroup::DEFAULT);
    let file = program.dir.join("trellis.toml");
    for (text, expected) in [
        ("[ai.actions]\nallow = [\"focus\"\n", &[][..]),
        ("[ai.actions]\nallow = [\"focus\"]\n", &[ActionGroup::Focus]),
        ("[bar]\nheight_px = 9999\n", &[]),
        ("", &ActionGroup::DEFAULT),
    ] {
        std::fs::write(&file, text)?;
        program.wait_until_allowed(expected).await?;
    }
    std::fs::remove_file(&file)?;
    program.wait_until_allowed(&[]).await
}

/// A config that cannot be read says nothing about what the user allows, so nothing is.
#[tokio::test]
async fn starting_with_a_broken_config_allows_no_actions() -> TestResult {
    let good = Program::start("good", "")?;
    assert_eq!(good.allowed().await?, ActionGroup::DEFAULT);
    let broken = Program::start("broken", "[ai.actions]\nallow = [\"everything\"]\n")?;
    assert_eq!(broken.allowed().await?, []);
    Ok(())
}
