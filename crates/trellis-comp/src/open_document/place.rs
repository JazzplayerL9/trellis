//! Where a document or folder is: resolves a path below the home folder and opens it.
//!
//! # Outside the trusted folders
//! Only what the user is shown on a card, so names decide what no card is made for: hidden
//! ones, Trellis's own folders, and names that sound like secrets. The last is a guess that
//! errs towards refusing; a secret under a harmless name still gets the card. All refusals there
//! are one and the same ([`unavailable`]).
//!
//! # Synced folders
//! Recognized by hints ([`trellis_proto::synced_folders`]). One that shows none is taken for an
//! ordinary folder, for which the user is asked too, but may agree for a chat.

use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use trellis_proto::ai_actions::is_deceptive;
use trellis_proto::documents::{DocumentPlace, unavailable};
use trellis_proto::synced_folders::{self, mounts};
use trellis_proto::{ActionError, ActionErrorCode};

use super::{TRUSTED_FOLDERS, refused};

/// The largest document opened.
pub const MAX_DOCUMENT_BYTES: u64 = 50 * 1024 * 1024;

/// What tells one state of one file from another.
type Identity = (u64, u64, u64, i64, i64);

/// An [`Identity`] as text, to be compared by others.
fn stamp((dev, ino, size, seconds, nanos): Identity) -> String {
    format!("{dev}:{ino}:{size}:{seconds}.{nanos}")
}

/// A regular file or a folder below the home folder, open.
#[derive(Debug)]
pub struct Found {
    root: PathBuf,
    relative: PathBuf,
    path: PathBuf,
    file: File,
    identity: Identity,
    /// The folder it is directly in, or itself if it is one.
    within: Identity,
    place: DocumentPlace,
    folder: bool,
}

impl Found {
    /// Where it is.
    #[must_use]
    pub const fn place(&self) -> DocumentPlace {
        self.place
    }

    /// Whether it is a folder.
    #[must_use]
    pub const fn is_folder(&self) -> bool {
        self.folder
    }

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

    /// Changes when the file is replaced or changed, and differs between files. A folder's
    /// stays the same while its content changes.
    #[must_use]
    pub fn stamp(&self) -> String {
        stamp(self.identity)
    }

    /// Changes when the folder it is directly in is replaced by another; its own [`Self::stamp`]
    /// if it is a folder itself.
    #[must_use]
    pub fn folder_stamp(&self) -> String {
        stamp(self.within)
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
    if meta.is_dir() {
        // The number of a folder that is gone may be given to the next one, but not its birth
        // time. Not every file system has one.
        let born = meta
            .created()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        let seconds = i64::try_from(born.as_secs()).unwrap_or(i64::MAX);
        return Ok((
            meta.dev(),
            meta.ino(),
            0,
            seconds,
            i64::from(born.subsec_nanos()),
        ));
    }
    Ok((
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}

/// `relative`, or `.` for the folder it is relative to.
fn or_itself(relative: &Path) -> &Path {
    if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    }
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
        or_itself(relative),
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

/// `name` in lower case without anything but letters and digits.
fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a folder or file name keeps its content from being opened: hidden ones hold settings
/// and secrets, and control or invisible characters could make one look like another.
fn is_off_limits(name: &str) -> bool {
    name.starts_with('.') || name.contains(|c: char| c.is_control() || is_deceptive(c))
}

/// What names of files and folders with secrets contain, as [`plain`] text.
const SECRET_WORDS: [&str; 24] = [
    "password",
    "passwd",
    "passwort",
    "passphrase",
    "passcode",
    "secret",
    "credential",
    "privatekey",
    "apikey",
    "accesskey",
    "sshkey",
    "gpgkey",
    "idrsa",
    "ided25519",
    "token",
    "recoverycode",
    "recoverykey",
    "recoveryphrase",
    "backupcode",
    "seedphrase",
    "keepass",
    "keyring",
    "keystore",
    "2fa",
];

/// Whether nothing with this name is opened outside the trusted folders. (Inside them, a project
/// may well be called "token-ring".)
fn is_kept_out(name: &str) -> bool {
    let plain = plain(name);
    // Trellis's own folders, which `$XDG_CONFIG_HOME` and the like can make visible ones.
    plain == "trellis" || SECRET_WORDS.iter().any(|word| plain.contains(word))
}

/// Whether `relative` below `home` is, or is in, a synced folder. `mounts` is what
/// [`synced_folders::mounts`] gives.
pub(super) fn is_synced(home: &Path, relative: &Path, mounts: &str) -> bool {
    relative
        .components()
        .any(|part| synced_folders::by_name(&part.as_os_str().to_string_lossy()).is_some())
        || relative
            .ancestors()
            .any(|folder| synced_folders::by_mark(&home.join(folder), home).is_some())
        || synced_folders::by_mount(&home.join(relative), mounts).is_some()
}

const OUTSIDE: &str = "Only what is in the user's home folder can be opened. Tell the user where \
                       it is instead.";

/// The one answer for everything that is not there or whose existence is nobody's business.
const MISSING: &str = "There is no such document. (Hidden files, and links that lead out of \
                       the folder, count as missing.)";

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
        or_itself(relative),
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
    )
    .ok()?;
    let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
    real.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// Finds what `asked` names (`~/...` or absolute) below `home`.
///
/// # Errors
/// Why it cannot be opened. In a trusted folder a hidden path and a link that leads out get the
/// same answer whether or not something is there; elsewhere everything does.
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
        return refused("Give the full path, starting with ~/ and without `..`.");
    }
    let inside = TRUSTED_FOLDERS.into_iter().find_map(|name| {
        let relative = wanted.strip_prefix(real.join(name)).ok()?;
        Some((name, relative))
    });
    if let Some((name, relative)) = inside {
        return find_trusted(&real, name, relative);
    }
    let Ok(relative) = wanted.strip_prefix(&real) else {
        return refused(OUTSIDE);
    };
    find_elsewhere(&real, relative).ok_or_else(unavailable)
}

/// Finds `relative` in the trusted folder `name`.
fn find_trusted(home: &Path, name: &str, relative: &Path) -> Result<Found, ActionError> {
    if !is_open_to_all(relative) {
        return Err(missing());
    }
    let Some(root) = trusted_root(home, name) else {
        return refused(
            "That folder is missing, a link, or can be changed by other users, so nothing in it \
             is opened.",
        );
    };
    let relative = resolve(&root, relative)
        .filter(|real| is_open_to_all(real))
        .ok_or_else(missing)?;
    let place = if is_synced(home, &Path::new(name).join(&relative), &mounts()) {
        DocumentPlace::Synced
    } else {
        DocumentPlace::Trusted
    };
    found(root, relative, place)
}

/// Finds `relative` below the home folder, outside the trusted folders. A link into one of those
/// leads there, so that its resolved path gives the same again.
fn find_elsewhere(home: &Path, relative: &Path) -> Option<Found> {
    let allowed = |path: &Path| {
        is_open_to_all(path)
            && !path
                .components()
                .any(|c| c.as_os_str().to_str().is_none_or(is_kept_out))
    };
    if !allowed(relative) {
        return None;
    }
    let relative = resolve(home, relative).filter(|real| allowed(real))?;
    for name in TRUSTED_FOLDERS {
        if let Ok(inside) = relative.strip_prefix(name) {
            return find_trusted(home, name, inside).ok();
        }
    }
    let place = if is_synced(home, &relative, &mounts()) {
        DocumentPlace::Synced
    } else {
        DocumentPlace::Home
    };
    found(home.to_path_buf(), relative, place).ok()
}

/// Opens the resolved path `relative` below `root`.
fn found(root: PathBuf, relative: PathBuf, place: DocumentPlace) -> Result<Found, ActionError> {
    let file = open(&root, &relative).map_err(|_| missing())?;
    let meta = file.metadata().map_err(|_| missing())?;
    let folder = meta.is_dir();
    if !folder {
        check(&meta)?;
    }
    let own = identity(&file).map_err(|_| missing())?;
    let within = match relative.parent() {
        Some(parent) if !folder => open(&root, parent)
            .and_then(|parent| identity(&parent))
            .map_err(|_| missing())?,
        _ => own,
    };
    // Joining nothing would leave a slash at the end.
    let path = if relative.as_os_str().is_empty() {
        root.clone()
    } else {
        root.join(&relative)
    };
    Ok(Found {
        root,
        relative,
        path,
        file,
        identity: own,
        within,
        place,
        folder,
    })
}

/// Refuses what is no plain, single, reasonably small file.
fn check(meta: &std::fs::Metadata) -> Result<(), ActionError> {
    if !meta.is_file() {
        return refused("That is neither a file nor a folder.");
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
