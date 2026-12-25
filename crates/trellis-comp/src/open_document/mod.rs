//! `open_document`: the AI opens a document of the user's in its default application.
//!
//! It does so without asking, if all of this holds. Everything else is refused; asking the user
//! about other places and other kinds is a later step *(planned)*.
//!
//! * **Where** ([`place`]): really inside `~/Projects` or `~/TrellisWorkspace`, after every
//!   symbolic link is resolved. The two are fixed, not a setting.
//! * **What** ([`kind`]): plain text, Markdown, CSV/TSV, PDF or a picture, by its name *and* its
//!   content. Nothing that is a program, or that the application may run.
//! * **With what** ([`handler`]): the user's default application for that type, started as an
//!   argument vector. No shell reads the path, and the AI chooses neither application nor
//!   options.
//!
//! # Content that applications run
//! Opening is only harmless while the application merely shows the file. So these are no
//! documents here, whatever folder they are in:
//!
//! * scripts and source code, and project files: an editor may start a language server for
//!   them, which runs the project's build scripts, or run tasks the project defines;
//! * office files: they may hold macros, load templates and pictures from elsewhere, and only
//!   the application's settings decide what comes of it;
//! * HTML, SVG and notebooks: scripts by design. Markdown may contain HTML, and some previews
//!   run it; and a Markdown editor may be the application for plain text. So text files of any
//!   kind with scripts, frames, event handlers or `javascript:` links are refused as well.
//!   Pictures from the internet stay allowed: a preview may load them, which tells their server
//!   that the document was opened;
//! * tables with formulas, which may fetch from the network or start programs;
//! * anything with an executable bit, and `.desktop` files.
//!
//! `CMakeLists.txt` and its like are refused by name. A text file may still address its editor:
//! Vim, for one, reads option lines (`modeline`) from it, in a sandbox that has had holes.
//!
//! A PDF can hold JavaScript. It is allowed: viewers run it in a sandbox or not at all, and
//! whether there is any cannot be seen without a full parser.
//!
//! # The same file
//! The decision is made on an open file, reached from the trusted folder by its resolved path
//! with `openat2` and no symbolic link on the way. Right before the application starts the same
//! path is opened again and must give the same, unchanged file ([`Found::is_still_there`]), and
//! the application is given that resolved path. What remains: the application opens the path
//! itself, a moment later. A program that runs as the user and may write in the trusted folder
//! can swap the file in between. Handing over `/proc/self/fd/N` instead would close that gap
//! only for applications that open it in the same process; most pass the name on to a running
//! instance, for which it is another file, and all would lose the file's name and folder. Such
//! a program gains little: it could start the application itself.
//!
//! # Research
//! - **`xdg-desktop-portal`, `OpenURI.OpenFile`** (behaviour only): takes a file descriptor, not
//!   a path, and refuses to choose silently for unknown types. It has a dialog of its own and
//!   no notion of trusted folders.
//! - **`gio open`, `xdg-open`**: default application from `mimeapps.list`. `xdg-open` is a shell
//!   script and falls back to a browser for anything; not used.
//! - **openat2(2)**: `RESOLVE_BENEATH`, `RESOLVE_NO_SYMLINKS`, `RESOLVE_NO_XDEV`.
//! - **VS Code, "Workspace Trust"**, and Zed's worktree trust: why opening a project's source
//!   file counts as running it.

pub mod handler;
pub mod kind;
pub mod place;

use std::path::PathBuf;

use trellis_proto::desktop_apps::InstalledApp;
use trellis_proto::{ActionError, ActionErrorCode};

use self::handler::Handlers;
use self::place::Found;

/// A document that may be opened, and how.
#[derive(Debug)]
pub struct Opening {
    /// The document.
    pub found: Found,
    /// The user's default application for it, with the document in its command line.
    pub app: InstalledApp,
}

/// Finds out whether and how the document `asked` names may be opened. `home` is the user's
/// home folder.
///
/// # Errors
/// Why not, as a sentence for the model.
pub fn prepare(
    home: &std::path::Path,
    handlers: &Handlers,
    asked: &str,
) -> Result<Opening, ActionError> {
    let found = place::find(home, asked)?;
    let kind = kind::of(&found)?;
    let app = handlers
        .for_file(kind.mimes(), found.path())
        .ok_or_else(|| {
            ActionError::new(
                ActionErrorCode::NotFound,
                "The user has no application for that kind of document.",
            )
        })?;
    Ok(Opening { found, app })
}

/// The folders whose documents the AI may open, below the home folder.
pub const TRUSTED_FOLDERS: [&str; 2] = ["Projects", WORKSPACE_FOLDER];

/// The trusted folder made for this: created when the first document is asked for.
pub const WORKSPACE_FOLDER: &str = "TrellisWorkspace";

/// Creates [`WORKSPACE_FOLDER`], private to the user, if nothing has that name.
pub fn create_workspace(home: &std::path::Path) {
    use std::os::unix::fs::DirBuilderExt as _;
    let path: PathBuf = home.join(WORKSPACE_FOLDER);
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => {
            tracing::warn!(error = %err, "could not create the AI's workspace folder");
        }
        _ => {}
    }
}

fn refused<T>(why: &str) -> Result<T, ActionError> {
    Err(ActionError::new(ActionErrorCode::Invalid, why))
}

#[cfg(test)]
mod tests;
