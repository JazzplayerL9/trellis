//! Commands the AI proposes, through a real supervisor socket: only the panel showing the
//! question gets one, only its exact answer counts, once and in time, and everything that
//! should withdraw it does. The test plays the AI, the panel and the compositor.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::confirm::{
    APPROVAL_LOG_FILE, ConfirmEvent, ConfirmLogEntry, Decision, Offer, Origin, PROPOSAL_LOG_FILE,
    Proposal,
};
use trellis_proto::conjure::ConjureStep;
use trellis_proto::documents::{
    Document, DocumentOffer, DocumentPlace, DocumentRisk, DocumentStep, OpenAs, OpenRequest,
    unavailable,
};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::terminal_command::{CommandRequest, TerminalCommand};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionReport, ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole,
    DesktopAction, IpcRequest, IpcResponse, PrivacyState, PrivacyTrigger, SupervisorEvent,
    TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::action_limits::LAUNCHES_WINDOW;
use trellis_supervisor::actions::{ActionDesk, ActionLog};
use trellis_supervisor::confirm::{ConfirmDesk, MAX_OFFERS, WEB_READ_FILE};
use trellis_supervisor::consent::Consent;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_supervisor::web::WebDesk;

#[path = "commands/workshop_calls.rs"]
mod workshop_calls;

#[path = "commands/system_reports.rs"]
mod system_reports;

#[path = "commands/ending.rs"]
mod ending;
#[path = "commands/scenes.rs"]
mod scenes;
#[path = "commands/web_lookup.rs"]
mod web_lookup;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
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
    desk: ConfirmDesk,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Has conversation `id` be the one under way, as `trellis-ai` notes it.
fn in_conversation(dir: &std::path::Path, id: u64) -> std::io::Result<()> {
    use trellis_proto::ai_conversation::{LAST_USED_FILE, stamp};
    std::fs::create_dir_all(dir.join("ai"))?;
    let note = stamp(std::time::SystemTime::now(), id);
    std::fs::write(dir.join("ai").join(LAST_USED_FILE), note)
}

impl Session {
    fn start(name: &str, config: &str, lifetime: Duration) -> Result<Self, AnyError> {
        Self::start_at(name, config, lifetime, Instant::now)
    }

    /// For documents: only a few may be opened in half a minute, so each request comes one later.
    fn documents(name: &str, lifetime: Duration) -> Result<Self, AnyError> {
        Self::unhurried(name, OPEN, lifetime)
    }

    /// Each request comes so much later that none is too soon after the last.
    fn unhurried(name: &str, config: &str, lifetime: Duration) -> Result<Self, AnyError> {
        let (start, requests) = (Instant::now(), AtomicU32::new(0));
        let clock = move || start + LAUNCHES_WINDOW * requests.fetch_add(1, Ordering::Relaxed);
        Self::start_at(name, config, lifetime, clock)
    }

    fn start_at(
        name: &str,
        config: &str,
        lifetime: Duration,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Result<Self, AnyError> {
        Self::start_with(name, config, lifetime, clock, None)
    }

    fn start_with(
        name: &str,
        config: &str,
        lifetime: Duration,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        web: Option<WebDesk>,
    ) -> Result<Self, AnyError> {
        let dir =
            std::env::temp_dir().join(format!("trellis-supcmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        in_conversation(&dir, 1)?;
        let socket = dir.join("run/supervisor.sock");
        let mut kept = None;
        let mut broker = SupervisorBroker::new(TrellisConfig::parse_and_validate(config)?)
            .with_actions(
                ActionDesk::with_log(ActionLog::new(dir.join("audit")))
                    .with_clock(clock)
                    .with_app_dirs(vec![dir.join("home/apps"), dir.join("system")])
                    .with_home(Some(dir.join("home")))
                    .with_confirm(|desk| {
                        let desk = desk
                            .with_dir(Some("/home/me".to_owned()))
                            .with_consent(Consent::new(dir.join("consent")))
                            .with_web_mark(
                                Some(dir.join("consent").join(WEB_READ_FILE)),
                                Some(dir.join("ai")),
                            )
                            .with_lifetime(lifetime);
                        kept = Some(desk.clone());
                        desk
                    }),
            );
        if let Some(web) = web {
            broker = broker.with_web(web);
        }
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
            desk: kept.ok_or("no desk")?,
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
        chat: None,
        typed: Vec::new(),
    }
}

fn answer(offer: &Offer, approve: bool) -> IpcRequest {
    IpcRequest::AnswerOffer {
        id: offer.id,
        shown: offer.what.clone(),
        decision: if approve { Decision::Yes } else { Decision::No },
    }
}

/// The command in `offer`.
fn text(offer: &mut Offer) -> std::io::Result<&mut TerminalCommand> {
    match &mut offer.what {
        Proposal::TerminalCommand(what) => Ok(what),
        _ => Err(std::io::Error::other("not a command")),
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
            document: None,
            scene: None,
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
    text(&mut offer)?.command.push('!');
    let changed = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&changed), Some(ActionErrorCode::Invalid));
    // It is used up, also for the right text.
    offer.what = real;
    let after = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&after), Some(ActionErrorCode::NotFound));

    ai.propose(ONE, "secret three").await??;
    let mut offer = panel.offer().await?;
    text(&mut offer)?.dir = "/".to_owned();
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
        decision: Decision::Yes,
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
        assert_eq!(text(&mut offer)?.command, "ls");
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
    // Turned off, or made unreadable, between the proposal and Run.
    for config in ["[ai.actions]\nallow = []\n", "[ai.actions\n"] {
        ai.propose(ONE, "ls").await??;
        let offer = panel.offer().await?;
        // Another change leaves it alone.
        session.broker.apply_config_toml(MORE).await?;
        assert!(panel.quiet().await);
        let _ = session.broker.apply_config_toml(config).await;
        assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
        assert!(session.logged(ConfirmEvent::Withdrawn).await);
        let late = panel.ask(&answer(&offer, true)).await?;
        assert!(!matches!(
            late,
            SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
        ));
        let off = ai.propose(ONE, "ls").await?;
        assert_eq!(code(&off), Some(ActionErrorCode::NotAllowed));
        session.broker.apply_config_toml(ALLOWED).await?;
        panel = session.panel(ONE).await?;
    }
    assert_eq!(session.text(APPROVAL_LOG_FILE), "", "nothing was approved");

    // With nothing waiting the question goes on as soon as it is allowed again.
    session.broker.apply_config_toml("").await?;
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
            document: None,
            scene: None,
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

const OPEN: &str = "[ai.actions]\nallow = [\"open\"]\n";
const LAUNCH: &str = "[ai.actions]\nallow = [\"launch\"]\n";

fn document(name: &str, risk: DocumentRisk) -> Document {
    Document {
        path: format!("/home/me/Projects/{name}"),
        app: "viewer".to_owned(),
        app_name: "Viewer".to_owned(),
        risk,
        place: DocumentPlace::Trusted,
        how: OpenAs::Default,
        options: Vec::new(),
        stamp: "1:2:3".to_owned(),
        folder_stamp: "4:5".to_owned(),
    }
}

fn link() -> OpenRequest {
    OpenRequest {
        path: INSPECT.to_owned(),
        ..OpenRequest::default()
    }
}

fn open(question: &str) -> IpcRequest {
    IpcRequest::OpenDocument {
        question: question.to_owned(),
        what: link(),
    }
}

impl Client {
    /// As the compositor: the next step about a document, answered with `outcome`.
    async fn answer_step(
        &mut self,
        outcome: Result<Document, ActionError>,
    ) -> Result<DocumentStep, AnyError> {
        let event = self.event().await?;
        self.answer_event(event, outcome).await
    }

    async fn answer_event(
        &mut self,
        event: SupervisorEvent,
        outcome: Result<Document, ActionError>,
    ) -> Result<DocumentStep, AnyError> {
        let SupervisorEvent::Document(request) = event else {
            return Err("no document".into());
        };
        self.send(&IpcRequest::AnswerAction {
            id: request.id,
            outcome: outcome.map(|document| ActionReport {
                summary: "Opened it.".to_owned(),
                undo: None,
                document: Some(Box::new(document)),
                scene: None,
            }),
        })
        .await?;
        assert_eq!(self.event().await?, ok());
        Ok(request.step)
    }

    /// As the AI: the answer to what was sent.
    async fn told(&mut self) -> Result<ActionResult, AnyError> {
        match self.event().await? {
            SupervisorEvent::Response(IpcResponse::Action(outcome)) => Ok(outcome),
            other => Err(format!("not a result: {other:?}").into()),
        }
    }
}

const INSPECT: &str = "~/Projects/link";

/// The first document needs a yes, which then holds for plain ones, also after a restart, until
/// its file is deleted.
#[tokio::test]
async fn the_first_document_asks_and_a_yes_is_remembered() -> TestResult {
    let session = Session::documents("first", LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let notes = document("notes.md", DocumentRisk::None);
    let consent = Consent::new(session.dir.join("consent"));

    // A decision about something else, and a yes to what then does not open, store nothing.
    for real in [false, true] {
        ai.send(&open(ONE)).await?;
        let step = comp.answer_step(Ok(notes.clone())).await?;
        assert_eq!(step, DocumentStep::Inspect(link()));
        let told = ai.told().await??;
        assert!(told.summary.contains("asked"), "{}", told.summary);
        assert_eq!(told.document, None, "the AI gets no path");
        let mut offer = panel.offer().await?;
        let expected = DocumentOffer {
            after_web: false,
            document: notes.clone(),
            standing: true,
        };
        assert_eq!(offer.what, Proposal::OpenDocument(expected.clone()));
        if real {
            panel.send(&answer(&offer, true)).await?;
            let changed = ActionError::new(ActionErrorCode::Failed, "changed");
            let step = comp.answer_step(Err(changed)).await?;
            assert_eq!(step, DocumentStep::Open(notes.clone()));
            panel.event().await?;
        } else {
            offer.what = Proposal::OpenDocument(DocumentOffer {
                after_web: false,
                standing: false,
                ..expected
            });
            let _ = panel.result(&answer(&offer, true)).await?;
            assert!(comp.quiet().await, "nothing is opened");
        }
        assert!(!consent.is_given());
    }

    ai.send(&open(ONE)).await?;
    comp.answer_step(Ok(notes.clone())).await?;
    ai.told().await??;
    let offer = panel.offer().await?;
    panel.send(&answer(&offer, true)).await?;
    let step = comp.answer_step(Ok(notes.clone())).await?;
    assert_eq!(step, DocumentStep::Open(notes.clone()));
    let name = "notes.md".to_owned();
    let told = [panel.event().await?, panel.event().await?];
    assert!(told.contains(&SupervisorEvent::DocumentOpened { name }));
    assert!(consent.is_given());
    assert!(session.text(APPROVAL_LOG_FILE).contains("notes.md"));

    // Now without asking, for any AI, with or without a panel.
    let plain = IpcRequest::PerformAction(DesktopAction::OpenDocument {
        path: INSPECT.to_owned(),
    });
    for request in [open(ONE), open(""), plain.clone()] {
        ai.send(&request).await?;
        comp.answer_step(Ok(notes.clone())).await?;
        comp.answer_step(Ok(notes.clone())).await?;
        assert_eq!(ai.told().await??.summary, "Opened it.");
        assert!(matches!(
            panel.event().await?,
            SupervisorEvent::DocumentOpened { .. }
        ));
    }
    // Taken back: without a panel there is nobody to ask.
    std::fs::remove_dir_all(session.dir.join("consent"))?;
    for request in [plain, open(""), open(TWO)] {
        ai.send(&request).await?;
        comp.answer_step(Ok(notes.clone())).await?;
        let refused = ai.told().await?;
        assert_eq!(code(&refused), Some(ActionErrorCode::Unsupported));
    }
    assert!(comp.quiet().await && panel.quiet().await);
    let refused = ai.propose(ONE, "ls").await?;
    assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
    Ok(())
}

/// Office files and formulas: one yes, one opening, also when plain documents need none.
#[tokio::test]
async fn a_risky_document_asks_every_time() -> TestResult {
    let session = Session::documents("risky", LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let consent = Consent::new(session.dir.join("consent"));
    let risks = [
        DocumentRisk::Office,
        DocumentRisk::OldOffice,
        DocumentRisk::Formulas,
        DocumentRisk::RemotePictures,
    ];
    for (n, risk) in risks.into_iter().enumerate() {
        if n == 3 {
            panel = session.panel(TWO).await?;
        }
        let question = if n < 3 { ONE } else { TWO };
        let letter = document("letter.docx", risk);
        ai.send(&open(question)).await?;
        comp.answer_step(Ok(letter.clone())).await?;
        ai.told().await??;
        let offer = panel.offer().await?;
        assert!(comp.quiet().await, "asked first");
        assert_eq!(
            offer.what,
            Proposal::OpenDocument(DocumentOffer {
                after_web: false,
                document: letter.clone(),
                standing: false,
            })
        );
        panel.send(&answer(&offer, true)).await?;
        // The compositor finds it changed the last time.
        let changed = ActionError::new(ActionErrorCode::Failed, "changed");
        let outcome = if n == 3 {
            Err(changed)
        } else {
            Ok(letter.clone())
        };
        let step = comp.answer_step(outcome).await?;
        assert_eq!(step, DocumentStep::Open(letter));
        panel.event().await?;
        if n < 3 {
            panel.event().await?;
        }
        assert_eq!(
            consent.is_given(),
            n > 0,
            "a yes to this one stores nothing"
        );
        consent.give()?;
    }
    assert!(panel.quiet().await, "the last one did not open");
    Ok(())
}

/// No decision, a refused path, and one that cannot be shown.
#[tokio::test]
async fn without_a_timely_yes_nothing_is_opened_or_stored() -> TestResult {
    let session = Session::documents("late", Duration::from_millis(300))?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    let consent = Consent::new(session.dir.join("consent"));
    let no = ActionError::new(ActionErrorCode::Invalid, "no");
    ai.send(&open(ONE)).await?;
    comp.answer_step(Err(no)).await?;
    assert_eq!(code(&ai.told().await?), Some(ActionErrorCode::Invalid));
    assert!(panel.quiet().await);

    // What cannot be shown exactly is not asked about.
    ai.send(&open(ONE)).await?;
    comp.answer_step(Ok(document("\u{e9}.md", DocumentRisk::None)))
        .await?;
    assert_eq!(code(&ai.told().await?), Some(ActionErrorCode::Unsupported));

    ai.send(&open(ONE)).await?;
    comp.answer_step(Ok(document("a.md", DocumentRisk::None)))
        .await?;
    ai.told().await??;
    let offer = panel.offer().await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    let late = panel.result(&answer(&offer, true)).await?;
    assert_eq!(code(&late), Some(ActionErrorCode::NotFound));
    assert!(comp.quiet().await && !consent.is_given());

    Ok(())
}

/// Turning documents off takes a waiting card away; another change of the settings does not,
/// although they do not allow commands.
#[tokio::test]
async fn a_document_card_goes_when_documents_are_turned_off() -> TestResult {
    let session = Session::documents("off", LONG)?;
    let mut comp = session.compositor().await?;
    let mut panel = session.panel(ONE).await?;
    let mut ai = session.connect(ClientRole::AiActions).await?;
    ai.send(&open(ONE)).await?;
    comp.answer_step(Ok(document("a.md", DocumentRisk::None)))
        .await?;
    ai.told().await??;
    let offer = panel.offer().await?;
    let other = "[ai.actions]\nallow = [\"open\", \"volume\"]\n";
    session.broker.apply_config_toml(other).await?;
    assert!(panel.quiet().await, "it stays");
    let off = "[ai.actions]\nallow = [\"terminal\"]\n";
    session.broker.apply_config_toml(off).await?;
    assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
    let _ = panel.ask(&answer(&offer, true)).await?;
    let consent = Consent::new(session.dir.join("consent"));
    assert!(comp.quiet().await && !consent.is_given());
    Ok(())
}

/// After a no, or none in time, to opening documents without asking, each card is for its one
/// document. A no to such a card, or to a risky one, says nothing about the rest.
#[tokio::test]
async fn a_declined_standing_yes_is_not_asked_for_again() -> TestResult {
    let notes = document("notes.md", DocumentRisk::None);
    let letter = document("letter.docx", DocumentRisk::Office);
    for expires in [false, true] {
        let lifetime = if expires {
            Duration::from_millis(500)
        } else {
            LONG
        };
        let session = Session::documents(if expires { "worn-e" } else { "worn" }, lifetime)?;
        let mut comp = session.compositor().await?;
        let mut ai = session.connect(ClientRole::AiActions).await?;
        let consent = Consent::new(session.dir.join("consent"));
        for (what, standing, approve) in [
            (&letter, false, false),
            (&notes, true, false),
            (&notes, false, false),
            (&notes, false, true),
            (&notes, false, true),
        ] {
            let mut panel = session.panel(ONE).await?;
            ai.send(&open(ONE)).await?;
            comp.answer_step(Ok(what.clone())).await?;
            ai.told().await??;
            let offer = panel.offer().await?;
            assert!(
                matches!(&offer.what, Proposal::OpenDocument(o) if o.standing == standing),
                "{offer:?}"
            );
            if approve {
                panel.send(&answer(&offer, true)).await?;
                comp.answer_step(Ok(what.clone())).await?;
                panel.event().await?;
            } else if expires {
                assert_eq!(panel.event().await?, SupervisorEvent::OfferGone(offer.id));
            } else {
                panel.result(&answer(&offer, false)).await??;
            }
            assert!(!consent.is_given());
        }
    }
    Ok(())
}

/// The panel names its question to the supervisor for documents too. That alone lets nobody
/// propose a command: it takes the `terminal` group, and the other way round.
#[tokio::test]
async fn a_question_is_no_permission() -> TestResult {
    for (config, commands) in [("", false), (OPEN, false), (ALLOWED, true)] {
        let session = Session::start("group", config, LONG)?;
        let mut comp = session.compositor().await?;
        let mut panel = session.panel(ONE).await?;
        let mut ai = session.connect(ClientRole::AiActions).await?;
        if commands {
            ai.send(&open(ONE)).await?;
            assert_eq!(code(&ai.told().await?), Some(ActionErrorCode::NotAllowed));
            assert!(panel.quiet().await && comp.quiet().await);
            ai.propose(ONE, "ls").await??;
            let _ = panel.offer().await?;
        } else {
            let refused = ai.propose(ONE, "ls").await?;
            assert_eq!(code(&refused), Some(ActionErrorCode::NotAllowed));
            assert!(panel.quiet().await && comp.quiet().await);
        }
    }
    Ok(())
}

/// Names of two conversations.
const CHAT: &str = "cccccccccccccccccccccccccccccccc";
const OTHER_CHAT: &str = "dddddddddddddddddddddddddddddddd";

fn elsewhere(path: &str) -> Document {
    Document {
        path: path.to_owned(),
        place: DocumentPlace::Home,
        ..document("", DocumentRisk::None)
    }
}

/// A session for opening things, with its compositor, a panel and an AI.
struct Opening {
    session: Session,
    comp: Client,
    panel: Client,
    ai: Client,
}

impl Opening {
    async fn new(name: &str) -> Result<Self, AnyError> {
        let session = Session::documents(name, LONG)?;
        Ok(Self {
            comp: session.compositor().await?,
            panel: in_chat(&session, ONE, CHAT).await?,
            ai: session.connect(ClientRole::AiActions).await?,
            session,
        })
    }

    async fn show(&mut self, question: &str, chat: &str) -> TestResult {
        self.panel = in_chat(&self.session, question, chat).await?;
        Ok(())
    }

    /// The AI asks for `what` in question [`ONE`]; `Some` is the card.
    async fn ask(&mut self, what: &Document) -> Result<Option<Offer>, AnyError> {
        self.ai.send(&open(ONE)).await?;
        self.comp.answer_step(Ok(what.clone())).await?;
        // Either the user is asked, or it is opened.
        let event = tokio::select! {
            offer = self.panel.offer() => {
                self.ai.told().await??;
                return Ok(Some(offer?));
            }
            event = self.comp.event() => event?,
        };
        let step = self.comp.answer_event(event, Ok(what.clone())).await?;
        assert_eq!(step, DocumentStep::Open(what.clone()));
        self.ai.told().await??;
        self.panel.event().await?;
        Ok(None)
    }

    /// The user answers `offer` for the chat, and it opens.
    async fn allow(&mut self, offer: &Offer, what: &Document) -> TestResult {
        self.panel.send(&for_chat(offer)).await?;
        self.comp.answer_step(Ok(what.clone())).await?;
        self.panel.event().await?;
        self.panel.event().await?;
        Ok(())
    }

    /// Allows `what` for the chat, which takes a card.
    async fn agree(&mut self, what: &Document) -> TestResult {
        let offer = self.ask(what).await?.ok_or("opened without asking")?;
        self.allow(&offer, what).await
    }

    /// Whether `what` takes a card. That is declined.
    async fn asks(&mut self, what: &Document) -> Result<bool, AnyError> {
        let offer = self.ask(what).await?;
        if let Some(offer) = &offer {
            self.panel.result(&answer(offer, false)).await??;
        }
        Ok(offer.is_some())
    }
}

async fn in_chat(session: &Session, question: &str, chat: &str) -> Result<Client, AnyError> {
    let mut client = session.connect(ClientRole::Shell).await?;
    let request = IpcRequest::ShowOffers {
        question: question.to_owned(),
        chat: Some(chat.to_owned()),
        typed: Vec::new(),
    };
    assert_eq!(client.ask(&request).await?, ok());
    Ok(client)
}

fn for_chat(offer: &Offer) -> IpcRequest {
    IpcRequest::AnswerOffer {
        id: offer.id,
        shown: offer.what.clone(),
        decision: Decision::ForChat,
    }
}

/// "For this chat" is for the same application and folder, in every question of that chat.
#[tokio::test]
async fn what_is_allowed_for_a_chat_is_not_asked_again_in_it() -> TestResult {
    let mut desk = Opening::new("chat").await?;
    let first = elsewhere("/home/me/Documents/a.md");
    let second = elsewhere("/home/me/Documents/b.md");
    // Once is once.
    let offer = desk.ask(&first).await?.ok_or("no card")?;
    desk.panel.send(&answer(&offer, true)).await?;
    desk.comp.answer_step(Ok(first.clone())).await?;
    desk.panel.event().await?;
    desk.panel.event().await?;
    desk.agree(&first).await?;
    assert!(!desk.asks(&first).await? && !desk.asks(&second).await?);
    assert_eq!(
        desk.session.events(APPROVAL_LOG_FILE)?,
        [ConfirmEvent::Approved, ConfirmEvent::ApprovedForChat]
    );
    // The next question of the chat.
    desk.show(ONE, CHAT).await?;
    assert!(!desk.asks(&second).await?);
    // Not for another folder, another application, a risky one or a synced folder.
    for other in [
        elsewhere("/home/me/Documents/below/a.md"),
        Document {
            app: "other".to_owned(),
            ..first.clone()
        },
        Document {
            risk: DocumentRisk::Formulas,
            ..first.clone()
        },
    ] {
        assert!(desk.asks(&other).await?, "{other:?}");
    }
    desk.show(ONE, CHAT).await?;
    let synced = Document {
        place: DocumentPlace::Synced,
        ..first.clone()
    };
    assert!(desk.asks(&synced).await?);
    // Nor for another folder in its place.
    let replaced = Document {
        folder_stamp: "4:6".to_owned(),
        ..first.clone()
    };
    assert!(desk.asks(&replaced).await?);
    // Nor for an AI that does not answer the question on screen.
    for question in [TWO, ""] {
        desk.ai.send(&open(question)).await?;
        desk.comp.answer_step(Ok(first.clone())).await?;
        assert_eq!(desk.ai.told().await?, Err(unavailable()));
    }
    assert!(desk.comp.quiet().await);
    Ok(())
}

#[tokio::test]
async fn the_end_of_a_chat_ends_what_was_allowed_for_it() -> TestResult {
    let mut desk = Opening::new("chat-end").await?;
    let what = elsewhere("/home/me/Documents/a.md");
    for end in ["another", "said", "lock", "blackout", "off", "unnamed"] {
        desk.show(ONE, CHAT).await?;
        desk.agree(&what).await.map_err(|e| format!("{end}: {e}"))?;
        assert!(!desk.asks(&what).await?, "{end}");
        match end {
            "another" => desk.show(ONE, OTHER_CHAT).await?,
            "said" => assert_eq!(desk.panel.ask(&IpcRequest::EndChat).await?, ok()),
            "unnamed" => desk.panel = desk.session.panel(ONE).await?,
            "off" => {
                let broker = &desk.session.broker;
                broker
                    .apply_config_toml("[ai.actions]\nallow = []\n")
                    .await?;
                broker.apply_config_toml(OPEN).await?;
            }
            _ => {
                let hidden = if end == "lock" { locked() } else { dark() };
                for state in [hidden, PrivacyState::default()] {
                    let event = desk.comp.ask(&IpcRequest::SetPrivacyState(state)).await?;
                    assert_eq!(event, ok());
                }
                // Blackout ends its connection.
                desk.ai = desk.session.connect(ClientRole::AiActions).await?;
            }
        }
        // The same conversation again, by its name.
        if !matches!(end, "said" | "off") {
            desk.show(ONE, CHAT).await?;
        }
        assert!(desk.asks(&what).await?, "{end}");
        desk.show(TWO, OTHER_CHAT).await?;
    }
    Ok(())
}

/// What cannot be allowed for a chat, whatever the panel says; and what did not open.
#[tokio::test]
async fn only_what_the_card_says_can_be_allowed_for_a_chat() -> TestResult {
    let mut desk = Opening::new("chat-not").await?;
    let what = elsewhere("/home/me/Documents/a.md");
    let synced = Document {
        place: DocumentPlace::Synced,
        ..what.clone()
    };
    for not in [synced, document("a.md", DocumentRisk::None)] {
        let offer = desk.ask(&not).await?.ok_or("no card")?;
        let refused = desk.panel.result(&for_chat(&offer)).await?;
        assert_eq!(code(&refused), Some(ActionErrorCode::Invalid));
        assert!(desk.comp.quiet().await, "not opened either");
    }
    desk.show(ONE, CHAT).await?;
    let offer = desk.ask(&what).await?.ok_or("no card")?;
    desk.panel.send(&for_chat(&offer)).await?;
    let failed = ActionError::new(ActionErrorCode::Failed, "changed");
    desk.comp.answer_step(Err(failed)).await?;
    desk.panel.event().await?;
    assert!(desk.asks(&what).await?, "it did not open");
    // The chat ended while it was opened.
    let offer = desk.ask(&what).await?.ok_or("no card")?;
    desk.panel.send(&for_chat(&offer)).await?;
    let mut next = in_chat(&desk.session, TWO, OTHER_CHAT).await?;
    desk.comp.answer_step(Ok(what.clone())).await?;
    assert!(matches!(
        next.event().await?,
        SupervisorEvent::DocumentOpened { .. }
    ));
    for chat in [OTHER_CHAT, CHAT] {
        desk.show(ONE, chat).await?;
        assert!(desk.asks(&what).await?, "{chat}");
    }
    Ok(())
}

/// Outside the trusted folders the AI hears the same whether there is nothing or nobody to ask.
#[tokio::test]
async fn elsewhere_the_answer_does_not_say_what_is_there() -> TestResult {
    let mut desk = Opening::new("silent").await?;
    for (question, outcome) in [
        (ONE, Err(unavailable())),
        (TWO, Ok(elsewhere("/home/me/Documents/a.md"))),
        (ONE, Ok(elsewhere("/home/me/Documents/\u{e9}.md"))),
    ] {
        desk.ai.send(&open(question)).await?;
        desk.comp.answer_step(outcome).await?;
        assert_eq!(desk.ai.told().await?, Err(unavailable()));
    }
    assert!(desk.panel.quiet().await);
    let logs = desk.session.text("refused.jsonl") + &desk.session.text("actions.jsonl");
    assert!(
        !logs.contains("Documents") && !logs.contains("link"),
        "{logs}"
    );
    Ok(())
}
