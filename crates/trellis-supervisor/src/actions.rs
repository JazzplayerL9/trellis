//! The action desk: every desktop action the AI asks for passes here, on its way from
//! [`ClientRole::AiActions`](trellis_proto::ClientRole::AiActions) to the compositor.
//!
//! One action at a time, in this order: role, how fast they come ([`crate::action_limits`]),
//! Privacy Blackout, the user's `[ai.actions]` and the action's own bounds, hand-over to the
//! compositor, its answer, the audit log, the undo stack. [`crate::SupervisorBroker`] makes
//! the checks and owns the desk; the compositor checks lock, blackout and permission once more
//! as it acts.
//!
//! # The link
//! The compositor offers itself with [`trellis_proto::IpcRequest::ServeActions`] on the
//! connection it already keeps open. Without that (no compositor, or one from before this
//! existed) actions are refused as unsupported and everything read-only keeps working. A new
//! link replaces the old one and empties the undo stack, because window ids start again.
//!
//! # Audit log
//! [`ActionLog`] appends one JSON object per line, mode 0600, and keeps at most two files of
//! [`MAX_LOG_BYTES`] for what was done and two for what was refused, so a flood of refusals
//! cannot push out what happened. No text the model chose gets in: windows are ids, an
//! application or output name is kept only if it exists here, a document's path only if the
//! document was opened ([`DesktopAction::for_log`]), and
//! a refusal is a code. The folder is not the one the providers' programs run in, and a
//! symbolic link or other special file in the log's place is refused. Refusals during a
//! blackout are not logged: a blackout leaves no trace of what was attempted.
//!
//! Commands for a terminal are proposed, not performed, and have files of their own; see
//! [`crate::confirm`].
//!
//! # Undo
//! The compositor returns the inverse with each result. It stays here, in memory only.
//!
//! # Research
//! - **`sudo` I/O and event logs, `systemd` audit**: log the decision as well as the action,
//!   refusals included, in the process that decides rather than in the one that asks.
//! - **`logrotate`-style single rotation**: one older file bounds the size without needing to
//!   rewrite a file that is being appended to.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use tokio::sync::{mpsc, oneshot};
use tracing::warn;
use trellis_proto::ai_actions::{
    ACTION_LOG_FILE, ACTION_LOG_OLD_FILE, LoggedResult, REFUSAL_LOG_FILE, REFUSAL_LOG_OLD_FILE,
};
use trellis_proto::confirm::{
    APPROVAL_LOG_FILE, APPROVAL_LOG_OLD_FILE, ConfirmEvent, ConfirmLogEntry, PROPOSAL_LOG_FILE,
    PROPOSAL_LOG_OLD_FILE,
};
use trellis_proto::desktop_apps::find_app;
use trellis_proto::documents::{DocumentRequest, DocumentStep};
use trellis_proto::scene_plan::{SceneRequest, SceneStep};
use trellis_proto::terminal_command::{CommandRequest, TerminalCommand};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionLogEntry, ActionRequest, ActionResult, DesktopAction,
    SupervisorEvent,
};

use crate::action_limits::{ActionLimits, TooFast};
use crate::confirm::ConfirmDesk;

pub use trellis_proto::ai_actions::ACTION_TIMEOUT;

/// Largest size of one audit log file; there are at most four.
pub const MAX_LOG_BYTES: u64 = 256 * 1024;

/// Most actions that can be undone, newest first.
pub const MAX_UNDO: usize = 20;

/// The bounded audit log in one folder.
#[derive(Debug, Clone)]
pub struct ActionLog {
    dir: PathBuf,
    max_bytes: u64,
}

impl ActionLog {
    /// Logs into `dir`, created with mode 0700 when first needed.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            max_bytes: MAX_LOG_BYTES,
        }
    }

    /// Appends `entry`, first moving a full file aside.
    ///
    /// # Errors
    /// Any I/O error.
    pub fn append(&self, entry: &ActionLogEntry) -> io::Result<()> {
        let files = match &entry.result {
            LoggedResult::Refused(code) if code.is_refusal() => {
                (REFUSAL_LOG_FILE, REFUSAL_LOG_OLD_FILE)
            }
            LoggedResult::Refused(_) | LoggedResult::Done(_) => {
                (ACTION_LOG_FILE, ACTION_LOG_OLD_FILE)
            }
        };
        self.append_line(serde_json::to_string(entry)?, files)
    }

    /// Appends a line about a proposal: what the user approved and what became of it
    /// in one pair of files, the rest in another.
    ///
    /// # Errors
    /// Any I/O error.
    pub fn append_decision(&self, entry: &ConfirmLogEntry) -> io::Result<()> {
        let files = match entry.confirm_event {
            ConfirmEvent::Approved | ConfirmEvent::ApprovedForChat | ConfirmEvent::Failed(_) => {
                (APPROVAL_LOG_FILE, APPROVAL_LOG_OLD_FILE)
            }
            ConfirmEvent::Proposed
            | ConfirmEvent::Cancelled
            | ConfirmEvent::Expired
            | ConfirmEvent::Withdrawn
            | ConfirmEvent::Refused(_) => (PROPOSAL_LOG_FILE, PROPOSAL_LOG_OLD_FILE),
        };
        self.append_line(serde_json::to_string(entry)?, files)
    }

    fn append_line(&self, mut line: String, (current, old): (&str, &str)) -> io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        line.push('\n');
        let path = self.dir.join(current);
        let mut file = open_private(&path)?;
        let after = file
            .metadata()?
            .len()
            .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        if after > self.max_bytes {
            std::fs::rename(&path, self.dir.join(old))?;
            file = open_private(&path)?;
        }
        file.write_all(line.as_bytes())
    }
}

fn open_private(path: &std::path::Path) -> io::Result<File> {
    // `O_NONBLOCK` only matters for a FIFO, whose opening would otherwise wait for a reader.
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("the log is not a regular file"))
    }
}

/// Where the time comes from; tests bring their own.
#[derive(Clone)]
struct Clock(Arc<dyn Fn() -> Instant + Send + Sync>);

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self(Arc::new(Instant::now))
    }
}

/// The connection to the compositor that carries out actions.
#[derive(Debug)]
struct Link {
    generation: u64,
    requests: mpsc::Sender<SupervisorEvent>,
    waiting: Option<(u64, oneshot::Sender<ActionResult>)>,
}

#[derive(Debug, Default)]
struct DeskState {
    link: Option<Link>,
    undo: VecDeque<DesktopAction>,
    last_generation: u64,
}

/// The compositor connection's end of the link. Dropping it closes the link.
#[derive(Debug)]
pub struct ServingLink {
    desk: ActionDesk,
    generation: u64,
    requests: mpsc::Receiver<SupervisorEvent>,
}

impl ServingLink {
    /// The next action, document or approved command to send to the compositor; `None` once a
    /// newer link replaced this one.
    pub async fn next(&mut self) -> Option<SupervisorEvent> {
        self.requests.recv().await
    }
}

impl Drop for ServingLink {
    fn drop(&mut self) {
        self.desk.close_link(self.generation);
    }
}

/// See the [module docs](self).
#[derive(Debug, Clone, Default)]
pub struct ActionDesk {
    state: Arc<Mutex<DeskState>>,
    /// Held while one action runs: the next waits its turn.
    turn: Arc<tokio::sync::Mutex<()>>,
    next_id: Arc<AtomicU64>,
    log: Option<ActionLog>,
    /// Where installed applications are looked up for the log.
    app_dirs: Vec<PathBuf>,
    /// The user's own folder.
    home: Option<PathBuf>,
    limits: Arc<Mutex<ActionLimits>>,
    confirm: ConfirmDesk,
    clock: Clock,
}

impl ActionDesk {
    /// A desk that keeps an audit log. [`Self::default`] keeps none (tests).
    #[must_use]
    pub fn with_log(log: ActionLog) -> Self {
        Self {
            confirm: ConfirmDesk::with_log(log.clone()),
            log: Some(log),
            ..Self::default()
        }
    }

    /// Names launched applications in the log if they are installed in `dirs`
    /// ([`trellis_proto::desktop_apps::application_dirs`]).
    #[must_use]
    pub fn with_app_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.app_dirs = dirs;
        self
    }

    /// Applications found under `home` are the user's own, not the system's.
    #[must_use]
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// Whether `id` starts an application that is installed for the whole system: whoever can
    /// write in the user's folder could have made any other. Unknown without a home folder.
    #[must_use]
    pub fn is_system_app(&self, id: &str) -> bool {
        let Some(home) = &self.home else {
            return false;
        };
        let real = |path: &PathBuf| path.canonicalize().unwrap_or_else(|_| path.clone());
        // The first folder that has it decides, as when it is started.
        self.app_dirs
            .iter()
            .find(|dir| find_app(std::slice::from_ref(*dir), id).is_some())
            .is_some_and(|dir| !dir.starts_with(home) && !real(dir).starts_with(real(home)))
    }

    /// Changes the desk for what the user confirms (its folder, its times).
    #[must_use]
    pub fn with_confirm(mut self, change: impl FnOnce(ConfirmDesk) -> ConfirmDesk) -> Self {
        self.confirm = change(self.confirm);
        self
    }

    /// What waits for the user's decision.
    #[must_use]
    pub const fn confirm(&self) -> &ConfirmDesk {
        &self.confirm
    }

    /// Takes the time for the rate limits from `clock` (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        self.clock = Clock(Arc::new(clock));
        self
    }

    /// Charges one request (`None` is an undo) against the rate limits.
    ///
    /// # Errors
    /// [`TooFast`] when there were too many.
    pub fn admit(&self, action: Option<&DesktopAction>) -> Result<(), TooFast> {
        let now = (self.clock.0)();
        self.limits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(action, now)
    }

    fn state(&self) -> MutexGuard<'_, DeskState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes a compositor connection the one that carries out actions.
    #[must_use]
    pub fn open_link(&self) -> ServingLink {
        let (tx, requests) = mpsc::channel(1);
        let mut state = self.state();
        state.last_generation = state.last_generation.wrapping_add(1);
        let generation = state.last_generation;
        state.undo.clear();
        state.link = Some(Link {
            generation,
            requests: tx,
            waiting: None,
        });
        drop(state);
        ServingLink {
            desk: self.clone(),
            generation,
            requests,
        }
    }

    /// The compositor connection `generation` ended. Ignored if a newer one took over.
    fn close_link(&self, generation: u64) {
        let mut state = self.state();
        if state
            .link
            .as_ref()
            .is_some_and(|l| l.generation == generation)
        {
            state.link = None;
            state.undo.clear();
        }
    }

    /// The compositor's answer to action `id`. Late or unknown answers are ignored.
    pub fn answer(&self, id: u64, outcome: ActionResult) {
        let waiting = {
            let mut state = self.state();
            state
                .link
                .as_mut()
                .and_then(|link| link.waiting.take_if(|(waiting, _)| *waiting == id))
        };
        if let Some((_, reply)) = waiting {
            let _ = reply.send(outcome);
        }
    }

    /// Waits until no other action is running.
    pub async fn take_turn(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.turn).lock_owned().await
    }

    /// Hands `action` to the compositor and waits for its answer. The caller holds the turn.
    ///
    /// # Errors
    /// The compositor's own refusal, or that it is missing, hangs or went away.
    pub async fn forward(&self, action: DesktopAction) -> ActionResult {
        self.hand_over(|id| SupervisorEvent::Action(ActionRequest { id, action }))
            .await
    }

    /// Hands a command the user approved to the compositor, as [`Self::forward`] does.
    ///
    /// # Errors
    /// As for [`Self::forward`].
    pub async fn forward_command(&self, what: TerminalCommand) -> ActionResult {
        self.hand_over(|id| SupervisorEvent::RunCommand(CommandRequest { id, what }))
            .await
    }

    /// Has the compositor look at a document or open it, as [`Self::forward`] does.
    ///
    /// # Errors
    /// As for [`Self::forward`].
    pub async fn forward_document(&self, step: DocumentStep) -> ActionResult {
        self.hand_over(|id| SupervisorEvent::Document(DocumentRequest { id, step }))
            .await
    }

    /// Has the compositor look at a scene or start it, as [`Self::forward`] does.
    ///
    /// # Errors
    /// As for [`Self::forward`].
    pub async fn forward_scene(&self, step: SceneStep) -> ActionResult {
        self.hand_over(|id| SupervisorEvent::Scene(SceneRequest { id, step }))
            .await
    }

    async fn hand_over(&self, request: impl FnOnce(u64) -> SupervisorEvent + Send) -> ActionResult {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        let handed_over = {
            let mut state = self.state();
            state.link.as_mut().is_some_and(|link| {
                link.waiting = Some((id, reply));
                link.requests.try_send(request(id)).is_ok()
            })
        };
        if !handed_over {
            return Err(ActionError::new(
                ActionErrorCode::Unsupported,
                "The running compositor does not carry out AI actions. Tell the user to reload \
                 or restart Trellis; reading the desktop still works.",
            ));
        }
        match tokio::time::timeout(ACTION_TIMEOUT, answer).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(ActionError::new(
                ActionErrorCode::Failed,
                "The compositor went away before answering; call desktop_state to see what \
                 happened.",
            )),
            Err(_) => Err(ActionError::new(
                ActionErrorCode::TimedOut,
                "The compositor did not answer in time and may still act; call desktop_state \
                 before trying again.",
            )),
        }
    }

    /// The action that would undo the last one, left in place.
    #[must_use]
    pub fn last_undo(&self) -> Option<DesktopAction> {
        self.state().undo.back().cloned()
    }

    /// Forgets the last undo step.
    pub fn drop_last_undo(&self) {
        let _ = self.state().undo.pop_back();
    }

    /// Remembers how to undo the action that just finished.
    pub fn push_undo(&self, action: DesktopAction) {
        let mut state = self.state();
        if state.undo.len() >= MAX_UNDO {
            let _ = state.undo.pop_front();
        }
        state.undo.push_back(action);
    }

    /// Writes one audit entry; `outputs` are the names of the connected ones. A failure is
    /// reported in the supervisor's own log only: the action has already happened.
    pub fn record(
        &self,
        action: &DesktopAction,
        undo: bool,
        result: &ActionResult,
        outputs: &[String],
    ) {
        let Some(log) = &self.log else {
            return;
        };
        let entry = ActionLogEntry {
            time: std::time::SystemTime::now().into(),
            undo,
            // An application that started was found by the compositor.
            action: action.for_log(
                |id| result.is_ok() || find_app(&self.app_dirs, id).is_some(),
                |name| outputs.iter().any(|output| output == name),
                result.is_ok(),
            ),
            result: LoggedResult::from(result),
        };
        if let Err(err) = log.append(&entry) {
            warn!(error = %err, "could not write the AI action log");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn entry(id: u64) -> ActionLogEntry {
        ActionLogEntry {
            time: std::time::SystemTime::now().into(),
            undo: false,
            action: DesktopAction::FocusWindow { window_id: id },
            result: LoggedResult::Done("Done.".to_owned()),
        }
    }

    #[test]
    fn the_log_is_private_and_never_grows_past_two_files() -> TestResult {
        let root = std::env::temp_dir().join(format!("trellis-actlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("ai");
        let log = ActionLog {
            dir: dir.clone(),
            max_bytes: 1000,
        };
        for id in 0..200 {
            log.append(&entry(id))?;
        }
        let mut names = Vec::new();
        for file in std::fs::read_dir(&dir)? {
            let file = file?;
            assert!(file.metadata()?.len() <= 1000);
            assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
            names.push(file.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        assert_eq!(names, [ACTION_LOG_FILE, ACTION_LOG_OLD_FILE]);

        // A flood of refusals has its own two files and leaves the history alone.
        let history = std::fs::read(dir.join(ACTION_LOG_FILE))?;
        for id in 0..200 {
            log.append(&ActionLogEntry {
                result: LoggedResult::Refused(ActionErrorCode::NotAllowed),
                ..entry(id)
            })?;
        }
        assert_eq!(std::fs::read(dir.join(ACTION_LOG_FILE))?, history);
        assert!(dir.join(REFUSAL_LOG_OLD_FILE).metadata()?.len() <= 1000);
        // What may have happened is history, even without a good end.
        log.append(&ActionLogEntry {
            result: LoggedResult::Refused(ActionErrorCode::TimedOut),
            ..entry(199)
        })?;
        let newest = std::fs::read_to_string(dir.join(ACTION_LOG_FILE))?;
        let last: ActionLogEntry = serde_json::from_str(newest.lines().last().ok_or("empty")?)?;
        assert_eq!(last.action, DesktopAction::FocusWindow { window_id: 199 });
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    #[test]
    fn a_link_in_the_logs_place_is_not_followed() -> TestResult {
        let dir = std::env::temp_dir().join(format!("trellis-actlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let target = dir.join("precious");
        std::fs::write(&target, "mine")?;
        std::os::unix::fs::symlink(&target, dir.join(ACTION_LOG_FILE))?;
        assert!(ActionLog::new(dir.clone()).append(&entry(1)).is_err());
        assert_eq!(std::fs::read_to_string(&target)?, "mine");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn undo_steps_are_bounded_and_die_with_the_link() {
        let desk = ActionDesk::default();
        let link = desk.open_link();
        for id in 0..100 {
            desk.push_undo(DesktopAction::FocusWindow { window_id: id });
        }
        assert_eq!(desk.state().undo.len(), MAX_UNDO);
        assert_eq!(
            desk.last_undo(),
            Some(DesktopAction::FocusWindow { window_id: 99 })
        );
        // A replaced connection closing late must not take the new one down.
        let newer = desk.open_link();
        assert_eq!(desk.last_undo(), None);
        desk.push_undo(DesktopAction::FocusWindow { window_id: 1 });
        drop(link);
        assert!(desk.last_undo().is_some());
        drop(newer);
        assert!(desk.last_undo().is_none());
        assert!(desk.state().link.is_none());
    }
}
