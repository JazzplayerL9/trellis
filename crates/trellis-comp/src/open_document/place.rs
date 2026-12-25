//! Where a document is: resolves a path and opens the file, if it is in a trusted folder.

use std::fs::File;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use trellis_proto::{ActionError, ActionErrorCode};

use super::{TRUSTED_FOLDERS, refused};

/// What tells one state of one file from another.
type Identity = (u64, u64, u64, i64, i64);

/// A regular file in a trusted folder, open.
#[derive(Debug)]
pub struct Found {
    root: PathBuf,
    relative: PathBuf,
    path: PathBuf,
    file: File,
    identity: Identity,
}

impl Found {
    /// Its resolved path: absolute, without symbolic links.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The open file.
    #[must_use]
    pub const fn file(&self) -> &File {
        &self.file
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        let name = self.path.file_name();
        name.and_then(std::ffi::OsStr::to_str).unwrap_or_default()
    }

    /// Whether its path still leads to this very file, unchanged since it was found.
    #[must_use]
    pub fn is_still_there(&self) -> bool {
        open(&self.root, &self.relative)
            .and_then(|file| identity(&file))
            .is_ok_and(|now| now == self.identity)
    }
}

fn identity(file: &File) -> std::io::Result<Identity> {
    let meta = file.metadata()?;
    Ok((
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}

/// Opens `relative` below `root` without following any symbolic link, leaving `root` or
/// entering another file system. Never waits (for a FIFO's other end).
fn open(root: &Path, relative: &Path) -> std::io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    let dir = openat2(
        CWD,
        root,
        flags | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let file = openat2(
        &dir,
        relative,
        flags | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH
            | ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS
            | ResolveFlags::NO_XDEV,
    )?;
    Ok(File::from(file))
}

/// The trusted folder `name`, resolved, if it is a real folder that only the user can change. A
/// symbolic link in its place could make any folder trusted, a cloud drive's too.
fn trusted_root(home: &Path, name: &str) -> Option<PathBuf> {
    let root = home.canonicalize().ok()?.join(name);
    let meta = std::fs::symlink_metadata(&root).ok()?;
    let private = meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0;
    (meta.is_dir() && private).then_some(root)
}

/// Whether a folder or file name keeps its content from being opened: hidden ones hold settings
/// and secrets, control characters could make one look like another, and a folder that looks like a synced Google Drive is never trusted, even inside
/// a trusted one. (The last goes by the name alone. A drive elsewhere is not trusted anyway.)
fn is_off_limits(name: &str) -> bool {
    let plain: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    name.starts_with('.')
        || name.contains(char::is_control)
        || plain.contains("googledrive")
        || plain == "mydrive"
}

const OUTSIDE: &str = "Only documents in ~/Projects and ~/TrellisWorkspace can be opened. Tell \
                       the user where the document is instead.";

/// Finds the file `asked` names (`~/...` or absolute) in a trusted folder below `home`.
///
/// # Errors
/// Why it cannot be opened. A path outside is refused without looking whether it exists.
pub fn find(home: &Path, asked: &str) -> Result<Found, ActionError> {
    let wanted = asked
        .strip_prefix("~/")
        .map_or_else(|| PathBuf::from(asked), |rest| home.join(rest));
    let climbs = wanted
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir));
    if !wanted.is_absolute() || climbs {
        return refused("Give the document's full path, starting with ~/ and without `..`.");
    }
    let Some(name) = TRUSTED_FOLDERS
        .into_iter()
        .find(|name| wanted.starts_with(home.join(name)))
    else {
        return refused(OUTSIDE);
    };
    let Some(root) = trusted_root(home, name) else {
        return refused(
            "That folder is missing, a link, or can be changed by other users, so nothing in it \
             is opened.",
        );
    };
    let missing = || ActionError::new(ActionErrorCode::NotFound, "There is no such document.");
    let resolved = wanted.canonicalize().map_err(|_| missing())?;
    let Ok(relative) = resolved.strip_prefix(&root).map(Path::to_path_buf) else {
        return refused("That is a link to something outside the folder. It is not opened.");
    };
    let readable = relative.components().all(
        |c| matches!(c, Component::Normal(n) if n.to_str().is_some_and(|n| !is_off_limits(n))),
    );
    if !readable {
        return refused("Hidden files, odd names and synced drives are not opened.");
    }
    if relative.as_os_str().is_empty() {
        return refused("That is a folder. Only documents can be opened.");
    }
    let file = open(&root, &relative).map_err(|_| missing())?;
    let meta = file.metadata().map_err(|_| missing())?;
    if !meta.is_file() {
        return refused("That is not a file. Only documents can be opened.");
    }
    if meta.mode() & 0o111 != 0 {
        return refused("That file is marked as a program, so it is not opened.");
    }
    if meta.nlink() > 1 {
        return refused("That file has another name somewhere else, so it is not opened.");
    }
    let identity = identity(&file).map_err(|_| missing())?;
    Ok(Found {
        root,
        relative,
        path: resolved,
        file,
        identity,
    })
}
