//! Commands the AI proposes, through a real supervisor socket: only the panel showing the
//! question gets one, only its exact answer counts, once and in time, and everything that
//! should withdraw it does. The test plays the AI, the panel and the compositor.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::confirm::{
    APPROVAL_LOG_FILE, ConfirmEvent, ConfirmLogEntry, Offer, Origin, PROPOSAL_LOG_FILE, Proposal,
};
use trellis_proto::conjure::ConjureStep;
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::terminal_command::{CommandRequest, TerminalCommand};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionReport, ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole,
    DesktopAction, IpcRequest, IpcResponse, PrivacyState, PrivacyTrigger, SupervisorEvent,
    TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::confirm::MAX_OFFERS;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const ONE: &str = "11111111111111111111111111111111";
const TWO: &str = "22222222222222222222222222222222";
const ALLOWED: &str = "[ai.actions]\nallow = [\"terminal\"]\n";
const MORE: &str = "[ai.actions]\nallow = [\"terminal\", \"conjure\", \"focus\", \"volume\"]\n";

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

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(200), self.event())
            .await
            .is_err()
    }

    async fn ask(&mut self, request: &IpcRequest) -> Result<SupervisorEvent, AnyError> {
        self.send(request).await?;
        self.event().await
    }

    async fn result(&mut self, request: &IpcRequest) -> Result<ActionResult, AnyError> {
        match self.ask(request).await? {
            SupervisorEvent::Response(IpcResponse::Action(outcome)) => Ok(outcome),
            other => Err(format!("not a result: {other:?}").into()),
        }
    }

    async fn propose(&mut self, question: &str, command: &str) -> Result<ActionResult, AnyError> {
        self.result(&propose(question, command)).await
    }

    async fn offer(&mut self) -> Result<Offer, AnyError> {
        match self.event().await? {
            SupervisorEvent::Offer(offer) => Ok(offer),
            other => Err(format!("not an offer: {other:?}").into()),
        }
    }

    /// As the compositor: the next command to run.
    async fn command(&mut self) -> Result<CommandRequest, AnyError> {
        match self.event().await? {
            SupervisorEvent::RunCommand(request) => Ok(request),
            other => Err(format!("not a command: {other:?}").into()),
        }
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
    fn start(name: &str, config: &str, lifetime: Duration) -> Result<Self, AnyError> {
        let dir =
            std::env::temp_dir().join(format!("trellis-supcmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let socket = dir.join("run/supervisor.sock");
        let broker = SupervisorBroker::new(TrellisConfig::parse_and_validate(config)?)
            .with_actions(
                ActionDesk::with_log(ActionLog::new(dir.join("audit"))).with_confirm(|desk| {
                    desk.with_dir(Some("/home/me".to_owned()))
                        .with_lifetime(lifetime)
                }),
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

    async fn panel(&self, question: &str) -> Result<Client, AnyError> {
        let mut client = self.connect(ClientRole::Shell).await?;
        assert_eq!(client.ask(&confirm(question)).await?, ok());
        Ok(client)
    }

    fn text(&self, file: &str) -> String {
        std::fs::read_to_string(self.dir.join("audit").join(file)).unwrap_or_default()
    }

    fn events(&self, file: &str) -> Result<Vec<ConfirmEvent>, AnyError> {
        self.text(file)
            .lines()
            .map(|line| Ok(serde_json::from_str::<ConfirmLogEntry>(line)?.confirm_event))
            .collect()
    }

    /// Waits until the log of proposals ends with `event`.
    async fn logged(&self, event: ConfirmEvent) -> bool {
        for _ in 0..500 {
            if self
                .events(PROPOSAL_LOG_FILE)
                .is_ok_and(|e| e.last() == Some(&event))
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
}

const LONG: Duration = Duration::from_mins(5);

const fn ok() -> SupervisorEvent {
    SupervisorEvent::Response(IpcResponse::Ok)
}

fn propose(question: &str, command: &str) -> IpcRequest {
    IpcRequest::ProposeCommand {
        question: question.to_owned(),
        command: command.to_owned(),
    }
}

fn confirm(question: &str) -> IpcRequest {
    IpcRequest::ShowOffers {
        question: question.to_owned(),
    }
}

fn answer(offer: &Offer, approve: bool) -> IpcRequest {
    IpcRequest::AnswerOffer {
        id: offer.id,
        shown: offer.what.clone(),
        approve,
    }
}

/// The command in `offer`.
const fn text(offer: &mut Offer) -> &mut TerminalCommand {
    match &mut offer.what {
        Proposal::TerminalCommand(what) => what,
    }
}

fn code(outcome: &ActionResult) -> Option<ActionErrorCode> {
    outcome.as_ref().err().map(|e| e.code)
}

fn denied(event: &SupervisorEvent) -> bool {
    matches!(
        event,
        SupervisorEvent::Response(IpcResponse::Error { code, .. }) if code == "permission_denied"
    )
}

const fn dark() -> PrivacyState {
    PrivacyState {
        active: true,
        trigger: Some(PrivacyTrigger::UserHotkey),
        clipboard_masked: true,
        session_locked: false,
    }
}

/// A lock with `blackout_on_screen_lock = false`.
const fn locked() -> PrivacyState {
    PrivacyState {
        active: false,
        trigger: None,
        clipboard_masked: false,
        session_locked: true,
    }
}

#[tokio::test]
async fn an_approved_command_runs_once_and_is_logged() -> TestResult {
    let session = Session::start("run", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;

    let told = ai.propose(ONE, "echo \"hi\" > 'a b'").await??;
    assert!(
        told.summary.contains("not told the decision"),
        "{}",
        told.summary
    );
    let offer = panel.offer().await?;
    let command = TerminalCommand {
        command: "echo \"hi\" > 'a b'".to_owned(),
        dir: "/home/me".to_owned(),
    };
    assert_eq!(offer.what, Proposal::TerminalCommand(command.clone()));
    assert_eq!(offer.origin, Origin::Question(ONE.to_owned()));
    assert_eq!(u128::from(offer.expires_in_ms), LONG.as_millis());
    assert!(comp.quiet().await, "nothing runs before the decision");
    assert_eq!(session.text(APPROVAL_LOG_FILE), "");
    assert!(!session.text(PROPOSAL_LOG_FILE).contains("echo"));

    panel.send(&answer(&offer, true)).await?;
    let request = comp.command().await?;
    assert_eq!(request.what, command);
    comp.send(&IpcRequest::AnswerAction {
        id: request.id,
        outcome: Ok(ActionReport {
            summary: "Running.".to_owned(),
            undo: None,
            opened: None,
        }),
    })
    .await?;
    assert_eq!(comp.event().await?, ok());
    assert!(matches!(
        panel.event().await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));
    assert!(ai.quiet().await, "the AI is not told");

    // The same answer again finds nothing.
    let again = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&again), Some(ActionErrorCode::NotFound));
    assert!(comp.quiet().await);

    let log = session.text(APPROVAL_LOG_FILE);
    let entry: ConfirmLogEntry = serde_json::from_str(log.trim_end())?;
    assert_eq!(entry.confirm_event, ConfirmEvent::Approved);
    assert_eq!(entry.approved, Some(offer.what));
    let mode = std::fs::metadata(session.dir.join("audit").join(APPROVAL_LOG_FILE))?
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(session.events(PROPOSAL_LOG_FILE)?, [ConfirmEvent::Proposed]);
    Ok(())
}

#[tokio::test]
async fn cancel_and_a_different_text_run_nothing() -> TestResult {
    let session = Session::start("cancel", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;

    ai.propose(ONE, "secret one").await??;
    let offer = panel.offer().await?;
    panel.result(&answer(&offer, false)).await??;
    let late = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&late), Some(ActionErrorCode::NotFound));

    ai.propose(ONE, "secret two").await??;
    let mut offer = panel.offer().await?;
    let real = offer.what.clone();
    text(&mut offer).command.push('!');
    let changed = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&changed), Some(ActionErrorCode::Invalid));
    // It is used up, also for the right text.
    offer.what = real;
    let after = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&after), Some(ActionErrorCode::NotFound));

    ai.propose(ONE, "secret three").await??;
    let mut offer = panel.offer().await?;
    text(&mut offer).dir = "/".to_owned();
    let moved = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&moved), Some(ActionErrorCode::Invalid));

    assert!(comp.quiet().await, "nothing ran");
    assert_eq!(session.text(APPROVAL_LOG_FILE), "");
    assert_eq!(
        session.events(PROPOSAL_LOG_FILE)?,
        [
            ConfirmEvent::Proposed,
            ConfirmEvent::Cancelled,
            ConfirmEvent::Proposed,
            ConfirmEvent::Refused(ActionErrorCode::Invalid),
            ConfirmEvent::Proposed,
            ConfirmEvent::Refused(ActionErrorCode::Invalid),
        ]
    );
    assert!(!session.text(PROPOSAL_LOG_FILE).contains("secret"));
    Ok(())
}

#[tokio::test]
async fn only_the_panel_that_shows_the_question_can_answer() -> TestResult {
    let session = Session::start("roles", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    // No panel, then one showing another question.
    let early = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&early), Some(ActionErrorCode::Unsupported));
    let mut panel = session.panel(TWO).await?;
    for token in [ONE, ""] {
        let other = ai.propose(token, "ls").await?;
        assert_eq!(code(&other), Some(ActionErrorCode::Unsupported));
    }
    assert!(panel.quiet().await);

    ai.propose(TWO, "ls").await??;
    let offer = panel.offer().await?;
    for role in [
        ClientRole::AiActions,
        ClientRole::AiAgent,
        ClientRole::Cli,
        ClientRole::ExternalMcp,
        ClientRole::Compositor,
        // Another connection of the shell itself: the bar's.
        ClientRole::Shell,
    ] {
        let mut client = session.connect(role).await?;
        assert!(
            denied(&client.ask(&answer(&offer, true)).await?),
            "{role:?}"
        );
        if role != ClientRole::Shell {
            assert!(denied(&client.ask(&confirm(ONE)).await?), "{role:?}");
        }
        if role != ClientRole::AiActions {
            let refused = client.propose(TWO, "ls").await?;
            assert_eq!(code(&refused), Some(ActionErrorCode::PermissionDenied));
        }
    }
    let mut odd = session.connect(ClientRole::Shell).await?;
    assert!(denied(&odd.ask(&confirm("short")).await?));

    // None of that ended the question or used the offer up.
    let wrong_id = IpcRequest::AnswerOffer {
        id: offer.id.wrapping_add(1),
        shown: offer.what.clone(),
        approve: true,
    };
    let wrong = panel.result(&wrong_id).await?;
    assert_eq!(code(&wrong), Some(ActionErrorCode::NotFound));
    assert!(comp.quiet().await);
    panel.send(&answer(&offer, true)).await?;
    assert_eq!(
        Proposal::TerminalCommand(comp.command().await?.what),
        offer.what
    );
    Ok(())
}

#[tokio::test]
async fn an_offer_ends_with_its_time_its_question_and_its_panel() -> TestResult {
    let session = Session::start("ends", ALLOWED, Duration::from_millis(300))?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    let late = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&late), Some(ActionErrorCode::NotFound));
    assert_eq!(
        session.events(PROPOSAL_LOG_FILE)?.last(),
        Some(&ConfirmEvent::Expired)
    );

    // A newer question, on another connection, takes over from this one.
    let session = Session::start("ends2", ALLOWED, LONG)?;
    let mut comp2 = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    let mut newer = session.panel(TWO).await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    assert!(!matches!(
        panel.ask(&answer(&offer, true)).await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));
    let old = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&old), Some(ActionErrorCode::Unsupported));

    // Closing the panel withdraws it.
    ai.propose(TWO, "ls").await??;
    let _ = newer.offer().await?;
    drop(newer);
    assert!(session.logged(ConfirmEvent::Withdrawn).await);
    let closed = ai.propose(TWO, "ls").await?;
    assert_eq!(code(&closed), Some(ActionErrorCode::Unsupported));
    assert!(comp.quiet().await && comp2.quiet().await);
    Ok(())
}

#[tokio::test]
async fn one_at_a_time_and_only_a_few() -> TestResult {
    let session = Session::start("few", ALLOWED, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    for _ in 0..MAX_OFFERS {
        ai.propose(ONE, "ls").await??;
        let swap = ai.propose(ONE, "rm x").await?;
        assert_eq!(code(&swap), Some(ActionErrorCode::RateLimited));
        let mut offer = panel.offer().await?;
        assert_eq!(text(&mut offer).command, "ls");
        panel.result(&answer(&offer, false)).await??;
    }
    let more = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&more), Some(ActionErrorCode::RateLimited));
    Ok(())
}

#[tokio::test]
async fn what_cannot_be_shown_or_is_not_allowed_is_refused() -> TestResult {
    let session = Session::start("refused", "", LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let off = ai.propose(ONE, "secret").await?;
    assert_eq!(
        code(&off),
        Some(ActionErrorCode::NotAllowed),
        "off by default"
    );
    session.broker.apply_config_toml(ALLOWED).await?;
    for bad in ["", "secret\nrm x", "secret \u{202e}", "secret\u{1b}[2J"] {
        let refused = ai.propose(ONE, bad).await?;
        assert_eq!(code(&refused), Some(ActionErrorCode::Invalid), "{bad:?}");
    }
    assert!(panel.quiet().await);
    assert!(!session.text(PROPOSAL_LOG_FILE).contains("secret"));
    assert_eq!(session.events(PROPOSAL_LOG_FILE)?.len(), 5);
    Ok(())
}

#[tokio::test]
async fn blackout_and_a_config_change_come_first() -> TestResult {
    let session = Session::start("dark", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    // Turned off between the proposal and Run.
    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    session
        .broker
        .apply_config_toml("[ai.actions]\nallow = []\n")
        .await?;
    let off = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&off), Some(ActionErrorCode::NotAllowed));
    assert_eq!(
        session.events(APPROVAL_LOG_FILE)?,
        [
            ConfirmEvent::Approved,
            ConfirmEvent::Failed(ActionErrorCode::NotAllowed)
        ]
    );
    session.broker.apply_config_toml(ALLOWED).await?;

    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    comp.send(&IpcRequest::SetPrivacyState(dark())).await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    assert_eq!(comp.event().await?, ok());
    assert!(!matches!(
        panel.ask(&answer(&offer, true)).await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));
    let mut other = session.connect(ClientRole::Shell).await?;
    assert!(denied(&other.ask(&confirm(TWO)).await?));
    assert!(comp.quiet().await, "nothing ran");
    Ok(())
}

#[tokio::test]
async fn a_failure_to_start_is_told_to_the_user_only() -> TestResult {
    let session = Session::start("fails", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    panel.send(&answer(&offer, true)).await?;
    let request = comp.command().await?;
    comp.send(&IpcRequest::AnswerAction {
        id: request.id,
        outcome: Err(ActionError::new(ActionErrorCode::Failed, "No terminal.")),
    })
    .await?;
    assert!(matches!(
        panel.event().await?,
        SupervisorEvent::Response(IpcResponse::Action(Err(e))) if e.message == "No terminal."
    ));
    assert!(ai.quiet().await);
    assert_eq!(
        session.events(APPROVAL_LOG_FILE)?.last(),
        Some(&ConfirmEvent::Failed(ActionErrorCode::Failed))
    );
    Ok(())
}

#[tokio::test]
async fn a_lock_withdraws_what_waits_even_without_a_blackout() -> TestResult {
    let session = Session::start("lock", ALLOWED, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;

    comp.send(&IpcRequest::SetPrivacyState(locked())).await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    assert_eq!(comp.event().await?, ok());
    let late = panel.ask(&answer(&offer, true)).await?;
    assert!(!matches!(
        late,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));
    let proposed = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&proposed), Some(ActionErrorCode::Locked));
    let mut other = session.connect(ClientRole::Shell).await?;
    assert!(denied(&other.ask(&confirm(TWO)).await?));
    assert!(comp.quiet().await, "nothing ran");
    Ok(())
}

/// The panel never even shows one.
#[tokio::test]
async fn a_command_for_trellis_own_ai_is_not_shown() -> TestResult {
    let session = Session::start("own", ALLOWED, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let refused = ai.propose(ONE, "trellis-ai memory add x").await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::PermissionDenied));
    assert!(panel.quiet().await);
    assert!(!session.text(PROPOSAL_LOG_FILE).contains("memory"));
    Ok(())
}

/// Proposals count against the limit for all actions, so refused ones cannot go on for ever.
#[tokio::test]
async fn proposals_count_as_actions() -> TestResult {
    let session = Session::start("limit", ALLOWED, LONG)?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let mut codes = Vec::new();
    for _ in 0..40 {
        codes.extend(code(&ai.propose(ONE, "ls").await?));
    }
    // No panel shows the question, until even asking is too much.
    assert_eq!(codes.first(), Some(&ActionErrorCode::Unsupported));
    assert!(codes.contains(&ActionErrorCode::RateLimited), "{codes:?}");
    Ok(())
}

fn widget(step: ConjureStep) -> IpcRequest {
    IpcRequest::PerformAction(DesktopAction::Conjure {
        step,
        widget: Some("note".to_owned()),
    })
}

/// The AI cannot put text or a window beside what the user is deciding about.
#[tokio::test]
async fn nothing_else_is_done_while_a_command_waits() -> TestResult {
    let session = Session::start("alone", MORE, LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let volume = IpcRequest::PerformAction(DesktopAction::SetVolume { percent: 30 });
    // Something to undo later.
    ai.send(&volume).await?;
    let SupervisorEvent::Action(request) = comp.event().await? else {
        return Err("no action".into());
    };
    comp.send(&IpcRequest::AnswerAction {
        id: request.id,
        outcome: Ok(ActionReport {
            summary: "Set.".to_owned(),
            undo: Some(DesktopAction::SetVolume { percent: 50 }),
            opened: None,
        }),
    })
    .await?;
    assert_eq!(comp.event().await?, ok());
    assert!(matches!(
        ai.event().await?,
        SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
    ));

    ai.propose(ONE, "ls").await??;
    let offer = panel.offer().await?;
    let mut another = session.connect(ClientRole::AiActions).await?;
    for request in [
        widget(ConjureStep::Create),
        widget(ConjureStep::Update),
        volume,
        IpcRequest::UndoAction,
    ] {
        for client in [&mut ai, &mut another] {
            let refused = client.result(&request).await?;
            assert_eq!(
                code(&refused),
                Some(ActionErrorCode::RateLimited),
                "{request:?}"
            );
        }
    }
    assert!(comp.quiet().await, "nothing reached the compositor");

    // The refusals changed nothing, and after the decision all is as before.
    panel.result(&answer(&offer, false)).await??;
    ai.send(&IpcRequest::UndoAction).await?;
    assert!(matches!(
        comp.event().await?,
        SupervisorEvent::Action(request)
            if request.action == DesktopAction::SetVolume { percent: 50 }
    ));
    Ok(())
}

#[tokio::test]
async fn nothing_is_proposed_after_a_widget_was_changed_for_the_question() -> TestResult {
    let session = Session::start("widget", MORE, LONG)?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.result(&widget(ConjureStep::Create)).await??;
    let refused = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::RateLimited));
    assert!(panel.quiet().await, "it is not shown");
    // The next question starts afresh.
    let mut next = session.panel(TWO).await?;
    ai.propose(TWO, "ls").await??;
    let _ = next.offer().await?;
    Ok(())
}

/// A press meant for the one that just expired must not find another.
#[tokio::test]
async fn an_expired_command_is_the_last_one_for_its_question() -> TestResult {
    let session = Session::start("last", ALLOWED, Duration::from_millis(300))?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.propose(ONE, "ls").await??;
    let first = panel.offer().await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(first.id));
    let second = ai.propose(ONE, "rm x").await?;
    assert_eq!(code(&second), Some(ActionErrorCode::RateLimited));
    assert!(panel.quiet().await, "it is not shown");
    let mut next = session.panel(TWO).await?;
    ai.propose(TWO, "ls").await??;
    let _ = next.offer().await?;
    Ok(())
}

/// Whichever AI opened it, and also if the panel may show no commands.
#[tokio::test]
async fn the_panel_is_told_what_was_opened() -> TestResult {
    let session = Session::start("opened", "[ai.actions]\nallow = [\"open\"]\n", LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let open = IpcRequest::PerformAction(DesktopAction::OpenDocument {
        path: "~/Projects/link.md".to_owned(),
    });
    let opened = Ok(ActionReport {
        summary: "Opened notes.md in viewer.".to_owned(),
        undo: None,
        opened: Some("notes.md".to_owned()),
    });
    for outcome in [Err(ActionError::blackout()), opened] {
        ai.send(&open).await?;
        let SupervisorEvent::Action(request) = comp.event().await? else {
            return Err("no action".into());
        };
        let told = outcome.is_ok();
        comp.send(&IpcRequest::AnswerAction {
            id: request.id,
            outcome,
        })
        .await?;
        assert_eq!(comp.event().await?, ok());
        ai.event().await?;
        if told {
            let name = "notes.md".to_owned();
            assert_eq!(
                panel.event().await?,
                SupervisorEvent::DocumentOpened { name }
            );
        }
        assert!(panel.quiet().await);
    }
    let refused = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
    Ok(())
}
