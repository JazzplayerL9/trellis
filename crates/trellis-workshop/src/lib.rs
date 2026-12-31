//! # trellis-workshop
//!
//! The co-developer loop. While playing a game, mixing a song or modeling a part, the user
//! says what they notice ("the jump feels floaty"). The Workshop files that remark against the
//! project the user was looking at, and a background worker (Claude Code, run headless) works on
//! it in its own clone of the project. The worker follows the project's own rules (`AGENTS.md` /
//! `CLAUDE.md`) and reports back quietly. The user keeps playing.
//!
//! * [`discover`]: which project a window belongs to, from its *process* (binary, working
//!   directory, open files, command line, then remembered answers), never from its title.
//! * [`store`]: the inbox, results, sessions and learned answers under
//!   `$XDG_STATE_HOME/trellis/workshop`.
//! * [`capture`]: turns a remark plus the focused (or a named) window into a queued note, with
//!   a picture of that window if the user turned that on for the project.
//! * [`notes_file`]: remarks that are only notes, kept in the project's own folder.
//! * [`worker`]: batches a project's notes, runs Claude Code on its workshop branch, parses
//!   the outcome, and records it.
//! * [`cage`]: what that Claude Code run may reach.
//! * [`run`]: its process: stopped by blackout, the time limit or a tool it should not have.
//! * [`checkout`]: the clone it edits, and fetching its commits into the user's repository.
//! * [`config`]: optional `workshop.toml` (worker command, model, tools, timeouts). Projects need
//!   no configuration.
//!
//! ## Privacy
//! Capture and work both stop during Privacy Blackout. A note is not recorded while blackout is
//! on. A running worker is stopped when blackout begins, and its notes stay queued for later.
//! Notes are sent to the worker's model, so only remarks the user deliberately makes are captured:
//! no ambient recording. **Pictures are off** unless the user lists a project in `[worker]
//! picture_projects` (see [`config`]). Then a note's picture of its window is sent to the model
//! too: taken only when the user makes a remark, never during blackout or while locked, and
//! thrown away if blackout began while it was taken. Retention is described in [`store`].
//!
//! ## What the worker may do
//! The worker is a coding agent with a shell, reading text the user did not always write. It
//! works in its own clone of the project ([`checkout`]). Its commands run in a sandbox without
//! network, home folder or desktop, its file tools reach only the clone, and it has no web, MCP
//! or other tools ([`cage`] lists the limits, what holds each, and what stays open). The
//! project's build and tests run in the sandbox too, so a check that needs the network, a
//! display or a Unix socket is left for the user. Its commits arrive on the workshop branch and
//! stay there until the user has reviewed and merged them.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! No surveyed desktop (GNOME, KDE, Hyprland, XFCE, Niri, COSMIC, `dwl`) has a feedback-to-fix
//! loop. Window → process → project resolution borrows from how `KWin` and GNOME Shell match
//! windows to applications by process and `.desktop` metadata rather than by title, and from
//! editors' "project root = nearest `.git`" rule (VS Code, `JetBrains`, Helix). Keeping each
//! session's changes on a branch of its own follows Claude Code's `--worktree` practice; why it
//! is a clone here and not a worktree is in [`checkout`].

pub mod cage;
pub mod capture;
pub mod checkout;
pub mod config;
pub mod discover;
pub mod notes_file;
pub mod run;
pub mod store;
pub mod worker;

use std::path::PathBuf;

/// Everything that can go wrong in the Workshop.
#[derive(Debug, thiserror::Error)]
pub enum WorkshopError {
    /// Reading or writing the state directory failed.
    #[error("workshop store: {0}")]
    Store(String),
    /// Privacy Blackout is on.
    #[error("Privacy Blackout is active: nothing is captured or worked on")]
    PrivacyBlackout,
    /// The supervisor could not be asked whether blackout is on.
    #[error("cannot confirm Privacy Blackout is off: {0}")]
    Privacy(#[from] trellis_client::ClientError),
    /// No project could be found for the window.
    #[error("cannot tell which project {window} belongs to")]
    NoProject {
        /// A description of the window.
        window: String,
    },
    /// The remark is empty or too long.
    #[error("{0}")]
    BadNote(String),
    /// `--project` does not name a directory.
    #[error("{0} is not a directory")]
    NotADirectory(PathBuf),
    /// A window id that the desktop does not know.
    #[error("no window with id {0}")]
    UnknownWindow(u64),
    /// `workshop.toml` is invalid.
    #[error("workshop.toml: {0}")]
    Config(String),
    /// Git refused something.
    #[error("git: {0}")]
    Git(String),
    /// The worker could not be run or misbehaved.
    #[error("worker: {0}")]
    Worker(String),
}

impl From<trellis_client::BlackoutActive> for WorkshopError {
    fn from(_: trellis_client::BlackoutActive) -> Self {
        Self::PrivacyBlackout
    }
}
