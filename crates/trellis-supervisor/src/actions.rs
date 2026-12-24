//! The action desk: every desktop action the AI asks for passes here, on its way from
//! [`ClientRole::AiActions`](trellis_proto::ClientRole::AiActions) to the compositor.
//!
//! One action at a time, in this order: role, Privacy Blackout, the user's `[ai.actions]`
//! and the action's own bounds, hand-over to the compositor, its answer, the audit log, the
//! undo stack. [`crate::SupervisorBroker`] does the first two and owns the desk; the
//! compositor checks lock, blackout and permission once more as it acts.
//!
//! # The link
//! The compositor offers itself with [`trellis_proto::IpcRequest::ServeActions`] on the
//! connection it already keeps open. Without that (no compositor, or one from before this
//! existed) actions are refused as unsupported and everything read-only keeps working. A new
//! link replaces the old one and empties the undo stack, because window ids start again.
//!
//! # Audit log
//! [`ActionLog`] appends one JSON object per line, mode 0600, and keeps at most two files of
//! [`MAX_LOG_BYTES`]. Actions name windows by id, and [`DesktopAction::for_log`] drops text
//! that is not a valid id, so titles do not get in. Refusals during a blackout are not logged:
//! a blackout leaves no trace of what was attempted.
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
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tracing::warn;
use trellis_proto::ai_actions::{ACTION_LOG_FILE, ACTION_LOG_OLD_FILE, LoggedResult};
use trellis_proto::{
    ActionError, ActionErrorCode, ActionLogEntry, ActionRequest, ActionResult, DesktopAction,
};

/// How long the compositor gets to answer. Longer than its own limit for `wpctl` and
/// `brightnessctl`, so their failures are reported as such.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(3);

/// Largest size of one audit log file; there are at most two.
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
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let mut line = serde_json::to_string(entry)?;
        line.push('\n');
        let path = self.dir.join(ACTION_LOG_FILE);
        let mut file = open_private(&path)?;
        let after = file
            .metadata()?
            .len()
            .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        if after > self.max_bytes {
            std::fs::rename(&path, self.dir.join(ACTION_LOG_OLD_FILE))?;
            file = open_private(&path)?;
        }
        file.write_all(line.as_bytes())
    }
}

fn open_private(path: &std::path::Path) -> io::Result<File> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
}

/// The connection to the compositor that carries out actions.
#[derive(Debug)]
struct Link {
    generation: u64,
    requests: mpsc::Sender<ActionRequest>,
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
    requests: mpsc::Receiver<ActionRequest>,
}

impl ServingLink {
    /// The next action to send to the compositor; `None` once a newer link replaced this one.
    pub async fn next(&mut self) -> Option<ActionRequest> {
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
}

impl ActionDesk {
    /// A desk that keeps an audit log. [`Self::default`] keeps none (tests).
    #[must_use]
    pub fn with_log(log: ActionLog) -> Self {
        Self {
            log: Some(log),
            ..Self::default()
        }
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
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        let handed_over = {
            let mut state = self.state();
            state.link.as_mut().is_some_and(|link| {
                link.waiting = Some((id, reply));
                link.requests.try_send(ActionRequest { id, action }).is_ok()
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

    /// Writes one audit entry. A failure is reported in the supervisor's own log only: the
    /// action has already happened.
    pub fn record(&self, action: &DesktopAction, undo: bool, result: &ActionResult) {
        let Some(log) = &self.log else {
            return;
        };
        let entry = ActionLogEntry {
            time: std::time::SystemTime::now().into(),
            undo,
            action: action.for_log(),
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
        let newest = std::fs::read_to_string(dir.join(ACTION_LOG_FILE))?;
        let last: ActionLogEntry = serde_json::from_str(newest.lines().last().ok_or("empty")?)?;
        assert_eq!(last.action, DesktopAction::FocusWindow { window_id: 199 });
        std::fs::remove_dir_all(&root)?;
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
