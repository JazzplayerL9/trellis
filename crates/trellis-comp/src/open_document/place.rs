//! Where a document is: resolves a path and opens the file, if it is in a trusted folder.

use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use trellis_proto::ai_actions::is_deceptive;
use trellis_proto::{ActionError, ActionErrorCode};

use super::{TRUSTED_FOLDERS, refused};

/// The largest document opened.
pub const MAX_DOCUMENT_BYTES: u64 = 50 * 1024 * 1024;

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

    /// Changes when the file is replaced or changed, and differs between files.
    #[must_use]
    pub fn stamp(&self) -> String {
        let (dev, ino, size, seconds, nanos) = self.identity;
        format!("{dev}:{ino}:{size}:{seconds}.{nanos}")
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

/// The trusted folder `name` below `home` (both without symbolic links), if it is a real folder
/// that only the user can change. A symbolic link in its place could make any folder trusted, a
/// cloud drive's too.
fn trusted_root(home: &Path, name: &str) -> Option<PathBuf> {
    let root = home.join(name);
    let meta = std::fs::symlink_metadata(&root).ok()?;
    let private = meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0;
    (meta.is_dir() && private).then_some(root)
}

/// Whether a folder or file name keeps its content from being opened: hidden ones hold settings
/// and secrets, control or invisible characters could make one look like another, and a folder that
/// looks like a synced Google Drive is never trusted, even inside a trusted one. (The last goes by
/// the name alone. A drive elsewhere is not trusted anyway.)
fn is_off_limits(name: &str) -> bool {
    let plain: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    name.starts_with('.')
        || name.contains(|c: char| c.is_control() || is_deceptive(c))
        || plain.contains("googledrive")
        || plain == "mydrive"
}

const OUTSIDE: &str = "Only documents in ~/Projects and ~/TrellisWorkspace can be opened. Tell \
                       the user where the document is instead.";

/// The one answer for everything that is not there or whose existence is nobody's business.
const MISSING: &str = "There is no such document. (Hidden files, links that lead out of the \
                       folder, and synced drives count as missing.)";

fn missing() -> ActionError {
    ActionError::new(ActionErrorCode::NotFound, MISSING)
}

/// Whether every part of `relative` is a name that may be opened.
fn is_open_to_all(relative: &Path) -> bool {
    relative
        .components()
        .all(|c| matches!(c, Component::Normal(n) if n.to_str().is_some_and(|n| !is_off_limits(n))))
}

/// Where `relative` below `root` really is, relative to `root`. The kernel follows the symbolic
/// links and stops at the first that leaves `root`, so nothing outside is ever looked at. (An
/// absolute link does leave it, even if it leads back.)
fn resolve(root: &Path, relative: &Path) -> Option<PathBuf> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let dir = openat2(
        CWD,
        root,
        flags | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .ok()?;
    let file = openat2(
        &dir,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
    )
    .ok()?;
    let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
    real.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// Finds the file `asked` names (`~/...` or absolute) in a trusted folder below `home`.
///
/// # Errors
/// Why it cannot be opened. A path outside, a hidden one and a link that leads out get the same
/// answer whether or not something is there.
pub fn find(home: &Path, asked: &str) -> Result<Found, ActionError> {
    // A path that was resolved before starts with the home folder's real path.
    let real = home.canonicalize().map_err(|_| missing())?;
    let wanted = match (
        asked.strip_prefix("~/"),
        Path::new(asked).strip_prefix(home),
    ) {
        (Some(rest), _) => real.join(rest),
        (None, Ok(rest)) => real.join(rest),
        (None, Err(_)) => PathBuf::from(asked),
    };
    let climbs = wanted
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir));
    if !wanted.is_absolute() || climbs {
        return refused("Give the document's full path, starting with ~/ and without `..`.");
    }
    let inside = TRUSTED_FOLDERS.into_iter().find_map(|name| {
        let relative = wanted.strip_prefix(real.join(name)).ok()?;
        Some((name, relative))
    });
    let Some((name, relative)) = inside else {
        return refused(OUTSIDE);
    };
    if !is_open_to_all(relative) {
        return Err(missing());
    }
    let Some(root) = trusted_root(&real, name) else {
        return refused(
            "That folder is missing, a link, or can be changed by other users, so nothing in it \
             is opened.",
        );
    };
    if relative.as_os_str().is_empty() {
        return refused("That is a folder. Only documents can be opened.");
    }
    let relative = resolve(&root, relative)
        .filter(|real| is_open_to_all(real))
        .ok_or_else(missing)?;
    let file = open(&root, &relative).map_err(|_| missing())?;
    check(&file.metadata().map_err(|_| missing())?)?;
    let identity = identity(&file).map_err(|_| missing())?;
    Ok(Found {
        path: root.join(&relative),
        root,
        relative,
        file,
        identity,
    })
}

/// Refuses what is no plain, single, reasonably small file.
fn check(meta: &std::fs::Metadata) -> Result<(), ActionError> {
    if !meta.is_file() {
        return refused("That is not a file. Only documents can be opened.");
    }
    if meta.mode() & 0o111 != 0 {
        return refused("That file is marked as a program, so it is not opened.");
    }
    if meta.nlink() > 1 {
        return refused("That file has another name somewhere else, so it is not opened.");
    }
    if meta.len() > MAX_DOCUMENT_BYTES {
        return refused(
            "That file is over 50 MiB, so it is not opened. Tell the user where it is.",
        );
    }
    Ok(())
}
