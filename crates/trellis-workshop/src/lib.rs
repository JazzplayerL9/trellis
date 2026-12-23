//! # trellis-workshop
//!
//! The co-developer loop. While playing a game, mixing a song or modeling a part, the user
//! says what they notice ("the jump feels floaty"). The Workshop files that remark against the
//! project the user was looking at, and a background worker (Claude Code, run headless) works on
//! it in its own git worktree. The worker follows the project's own rules (`AGENTS.md` /
//! `CLAUDE.md`) and reports back quietly. The user keeps playing.
//!
//! * [`discover`]: which project a window belongs to, from its *process* (binary, working
//!   directory, open files, command line, then remembered answers), never from its title.
//! * [`store`]: the inbox, results, sessions and learned answers under
//!   `$XDG_STATE_HOME/trellis/workshop`.
//! * [`capture`]: turns a remark plus the focused (or a named) window into a queued note, with
//!   a picture of that window when one can be taken.
//! * [`worker`]: batches a project's notes, runs Claude Code on its workshop branch, parses
//!   the outcome, and records it.
//! * [`config`]: optional `workshop.toml` (worker command, model, tools, timeouts). Projects need
//!   no configuration.
//!
//! ## Privacy
//! Capture and work both stop during Privacy Blackout. A note is not recorded while blackout is
//! on. A running worker is stopped when blackout begins, and its notes stay queued for later.
//! Notes are sent to the worker's model, so only remarks the user deliberately makes are captured:
//! no ambient recording. **A note's picture of its window is sent to the model too** (the worker
//! reads it): the picture is taken only when the user makes a remark, never during blackout or
//! while locked, is thrown away if blackout began while it was taken, and can be turned off with
//! `[worker] attach_screenshots = false` (see [`config`]). Retention is described in [`store`].
//!
//! ## What the worker may do
//! The worker is a coding agent with the user's own permissions inside the project's workshop
//! worktree: it can edit files there and run commands, including the project's build and
//! checks. Claude Code confines its file edits to the worktree, but commands it runs are not
//! sandboxed by Trellis (building and testing code means running it). The defaults refuse
//! pushing, changing remotes and `sudo`, and `workshop.toml` can narrow the tool list further.
//! Changes stay on the workshop branch until the user merges them.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! No surveyed desktop (GNOME, KDE, Hyprland, XFCE, Niri, COSMIC, `dwl`) has a feedback-to-fix
//! loop. Window → process → project resolution borrows from how `KWin` and GNOME Shell match
//! windows to applications by process and `.desktop` metadata rather than by title, and from
//! editors' "project root = nearest `.git`" rule (VS Code, `JetBrains`, Helix). Isolating each
//! session's changes on its own branch and worktree follows Claude Code's `--worktree` practice.

pub mod capture;
pub mod config;
pub mod discover;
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
