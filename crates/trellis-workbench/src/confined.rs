//! One folder, reached through one open directory handle, with no way out of it.
//!
//! # How
//! Every access goes through `openat2(2)` with `RESOLVE_BENEATH`, `RESOLVE_NO_SYMLINKS`,
//! `RESOLVE_NO_MAGICLINKS` and `RESOLVE_NO_XDEV`, starting at the handle. The kernel refuses
//! `..` out of the folder, absolute paths, every symbolic link and every mount point while it
//! walks the path, so there is no moment between a check and its use. Paths are never compared
//! as text. A kernel without `openat2` (before 5.6) gives an error, not a fallback.
//!
//! What a path check cannot see is looked at on the opened file itself: only regular files of
//! this user with a single link are read or replaced (a second link could be a file from
//! elsewhere), and files are opened non-blocking so a FIFO cannot hang the caller.
//!
//! Replacing and deleting take the [`FileId`] the file had when the user was asked. A file that
//! is another one by then is left alone. Between that last look and the rename there is still a
//! moment in which another program could save the file; its version would be lost, but nothing
//! outside the folder is ever touched.
//!
//! # Research
//! `openat2(2)`, and `cap-std` (Apache-2.0 / MIT), which offers the same model as a library; a
//! direct call is used because the rules here are stricter (no links at all) and few.

use std::ffi::{CString, OsStr};
use std::fs::{File, Metadata};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, AsRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;
use std::time::Duration;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, fchmod, mkdirat, openat2, renameat,
    statat, unlinkat,
};
use rustix::io::Errno;
use rustix::path::Arg;
use trellis_proto::ai_actions::is_deceptive;

/// Longest path accepted, in bytes.
const MAX_PATH_BYTES: usize = 1024;

/// Most parts in a path.
const MAX_DEPTH: usize = 32;

/// How often a lookup is repeated when the kernel says the folder changed under it.
const RETRIES: usize = 16;

/// How many folders in folders [`Confined::clear_except`] takes apart. It only has to end.
const MAX_PASSES: usize = 100_000;

/// Why something in the folder was not done, as a sentence for the model. Never names a path
/// outside the folder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    /// Not a path this module accepts.
    #[error("{0}")]
    BadPath(&'static str),
    /// Nothing there.
    #[error("There is no such file or folder in the project.")]
    Missing,
    /// It leads through a link or out of the folder.
    #[error(
        "That path goes through a link or a mount, or leaves the project folder. Only files \
         that really are in the folder can be used."
    )]
    Outside,
    /// Something is there already.
    #[error("Something with that name exists already.")]
    Exists,
    /// It is not a plain file of the user.
    #[error("That is not a plain file that belongs to the project alone.")]
    NotPlain,
    /// It is not the file it was before.
    #[error("The file changed in the meantime, so it was left alone.")]
    Changed,
    /// Larger than the caller takes.
    #[error("That is larger than the {0} bytes allowed.")]
    TooLarge(u64),
    /// Anything else the system reports.
    #[error("The system refused: {0}")]
    System(String),
}

impl From<Errno> for FolderError {
    fn from(errno: Errno) -> Self {
        match errno {
            Errno::NOENT => Self::Missing,
            // ELOOP: a symbolic link; EXDEV: `..` out of the folder, or a mount.
            Errno::LOOP | Errno::XDEV => Self::Outside,
            Errno::EXIST => Self::Exists,
            Errno::NXIO => Self::NotPlain,
            other => Self::System(other.to_string()),
        }
    }
}

impl From<io::Error> for FolderError {
    fn from(error: io::Error) -> Self {
        Errno::from_io_error(&error).map_or_else(|| Self::System(error.to_string()), Self::from)
    }
}

/// A path inside a folder: plain names joined by `/`.
///
/// This is only tidiness and good error messages. What keeps an access inside the folder is the
/// kernel (see the [module docs](self)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelPath(Vec<String>);

impl RelPath {
    /// The folder itself.
    pub const ROOT: Self = Self(Vec::new());

    /// Reads `text`. `.` parts and doubled slashes are dropped.
    ///
    /// # Errors
    /// [`FolderError::BadPath`] for an absolute path, `..`, control characters or too long a
    /// path, or characters that cannot be seen or reorder text.
    pub fn parse(text: &str) -> Result<Self, FolderError> {
        if text.starts_with('/') {
            return Err(FolderError::BadPath(
                "Give a path inside the project folder, without a leading slash.",
            ));
        }
        if text.len() > MAX_PATH_BYTES || text.chars().any(char::is_control) {
            return Err(FolderError::BadPath(
                "That path is too long or has control characters in it.",
            ));
        }
        if text.chars().any(is_deceptive) {
            return Err(FolderError::BadPath(
                "That path has characters in it that cannot be seen or that reorder text.",
            ));
        }
        let parts: Vec<String> = text
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(str::to_owned)
            .collect();
        if parts.iter().any(|part| part == "..") {
            return Err(FolderError::BadPath("A path must not contain \"..\"."));
        }
        if parts.len() > MAX_DEPTH {
            return Err(FolderError::BadPath("That path has too many folders."));
        }
        Ok(Self(parts))
    }

    /// Its parts, outermost first.
    #[must_use]
    pub fn parts(&self) -> &[String] {
        &self.0
    }

    /// The last part.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// The folder it is in and its name.
    fn split(&self) -> Result<(Self, &str), FolderError> {
        let (name, parents) = self
            .0
            .split_last()
            .ok_or(FolderError::BadPath("Name a file, not the folder itself."))?;
        Ok((Self(parents.to_vec()), name))
    }

    fn as_text(&self) -> String {
        if self.0.is_empty() {
            ".".to_owned()
        } else {
            self.0.join("/")
        }
    }
}

impl std::fmt::Display for RelPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_text())
    }
}

/// Which file something is, and which state of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    device: u64,
    inode: u64,
    /// Its size in bytes.
    pub size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl FileId {
    /// An empty file with this inode number, for tests of what an approval covers.
    #[cfg(test)]
    pub(crate) const fn numbered(inode: u64) -> Self {
        Self {
            device: 1,
            inode,
            size: 0,
            modified: (0, 0),
            changed: (0, 0),
            mode: 0,
        }
    }

    /// When it was last written, since 1970.
    #[must_use]
    pub fn modified(&self) -> Duration {
        Duration::from_secs(u64::try_from(self.modified.0).unwrap_or(0))
    }

    fn of(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}

/// What an entry of a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular file with this many bytes.
    File(u64),
    /// A folder.
    Folder,
    /// A link, device, socket or FIFO: shown, never followed or opened.
    Other,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
}

/// A folder nothing here can leave. See the [module docs](self).
#[derive(Debug)]
pub struct Confined {
    root: OwnedFd,
    uid: u32,
}

/// How every path is resolved.
const RESOLVE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_XDEV);

fn resolve(
    dir: impl AsFd,
    path: impl Arg + Copy,
    flags: OFlags,
    mode: Mode,
) -> Result<OwnedFd, FolderError> {
    for _ in 0..RETRIES {
        match openat2(&dir, path, flags | OFlags::CLOEXEC, mode, RESOLVE) {
            Err(Errno::AGAIN | Errno::INTR) => {}
            other => return Ok(other?),
        }
    }
    Err(FolderError::Changed)
}

const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY);

impl Confined {
    /// Opens the folder at `path`, which must be absolute and free of symbolic links.
    ///
    /// # Errors
    /// The system's error if it is not such a folder.
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let flags = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
        let root = openat2(CWD, path, FOLDER | OFlags::CLOEXEC, Mode::empty(), flags)?;
        Ok(Self {
            root,
            uid: trellis_proto::runtime_paths::current_euid()?,
        })
    }

    fn folder(&self, path: &RelPath) -> Result<OwnedFd, FolderError> {
        resolve(&self.root, &path.as_text(), FOLDER, Mode::empty()).map_err(|error| match error {
            FolderError::System(_) => FolderError::Missing,
            other => other,
        })
    }

    /// The entries of the folder `path`, by name, at most `limit` of them, and whether there
    /// were more. Names that are not UTF-8 are left out: they could not be asked for.
    ///
    /// # Errors
    /// [`FolderError`] if it is not a folder in here.
    pub fn list(&self, path: &RelPath, limit: usize) -> Result<(Vec<Entry>, bool), FolderError> {
        let folder = self.folder(path)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if !matches!(name.to_bytes(), b"." | b"..")
                && let Ok(name) = name.to_str()
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        let more = names.len() > limit;
        names.truncate(limit);
        let entries = names
            .into_iter()
            .map(|name| {
                let kind = statat(&folder, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_or(
                    EntryKind::Other,
                    |stat| match FileType::from_raw_mode(stat.st_mode) {
                        FileType::RegularFile => {
                            EntryKind::File(u64::try_from(stat.st_size).unwrap_or_default())
                        }
                        FileType::Directory => EntryKind::Folder,
                        _ => EntryKind::Other,
                    },
                );
                Entry { name, kind }
            })
            .collect();
        Ok((entries, more))
    }

    fn plain(&self, file: &File) -> Result<Metadata, FolderError> {
        let meta = file.metadata()?;
        if meta.is_file() && meta.nlink() == 1 && meta.uid() == self.uid {
            Ok(meta)
        } else {
            Err(FolderError::NotPlain)
        }
    }

    /// The whole file `path`, if it has at most `max` bytes.
    ///
    /// # Errors
    /// [`FolderError`] if it is not a plain file in here, or too large.
    pub fn read(&self, path: &RelPath, max: u64) -> Result<Vec<u8>, FolderError> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = File::from(resolve(&self.root, &path.as_text(), flags, Mode::empty())?);
        if self.plain(&file)?.len() > max {
            return Err(FolderError::TooLarge(max));
        }
        let mut bytes = Vec::new();
        file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).is_ok_and(|len| len <= max) {
            Ok(bytes)
        } else {
            Err(FolderError::TooLarge(max))
        }
    }

    /// Which file is at `path`, or `None` if nothing is.
    ///
    /// # Errors
    /// [`FolderError`] if what is there is not a plain file in here.
    pub fn identify(&self, path: &RelPath) -> Result<Option<FileId>, FolderError> {
        match resolve(&self.root, &path.as_text(), OFlags::PATH, Mode::empty()) {
            Ok(found) => Ok(Some(FileId::of(&self.plain(&File::from(found))?))),
            Err(FolderError::Missing) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// Opens the folder `path`, making what is missing of it.
    fn make_folders(&self, path: &RelPath) -> Result<OwnedFd, FolderError> {
        let mut at = resolve(&self.root, ".", FOLDER, Mode::empty())?;
        for part in path.parts() {
            at = match resolve(&at, part.as_str(), FOLDER, Mode::empty()) {
                Err(FolderError::Missing) => {
                    match mkdirat(&at, part.as_str(), Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(errno) => return Err(errno.into()),
                    }
                    resolve(&at, part.as_str(), FOLDER, Mode::empty())?
                }
                other => other?,
            };
        }
        Ok(at)
    }

    /// Makes the new file `path` with `bytes` in it, and the folders it needs. Never touches
    /// what exists.
    ///
    /// # Errors
    /// [`FolderError::Exists`] if anything has that name, a link included.
    pub fn create(&self, path: &RelPath, bytes: &[u8]) -> Result<(), FolderError> {
        self.create_as(path, bytes, 0o644)
    }

    /// Like [`Self::create`], for the user alone.
    ///
    /// # Errors
    /// Those of [`Self::create`].
    pub fn create_private(&self, path: &RelPath, bytes: &[u8]) -> Result<(), FolderError> {
        self.create_as(path, bytes, 0o600)
    }

    fn create_as(&self, path: &RelPath, bytes: &[u8], mode: u32) -> Result<(), FolderError> {
        let (parent, name) = path.split()?;
        let folder = self.make_folders(&parent)?;
        create_in(&folder, name, bytes, mode)
    }

    /// Moves the plain file `path` to the name `to` in `other`, over what is there. For Trellis's
    /// own scratch folders.
    ///
    /// # Errors
    /// [`FolderError`] if it is not a plain file, or the two are on different file systems.
    pub fn move_to(&self, path: &RelPath, other: &Self, to: &str) -> Result<(), FolderError> {
        let (parent, name) = path.split()?;
        if self.identify(path)?.is_none() {
            return Err(FolderError::Missing);
        }
        Ok(renameat(self.folder(&parent)?, name, &other.root, to)?)
    }

    /// Moves the file `path`, if it is one of the user's with more than one name, to the name
    /// `to` in `other`; the other names stay. Says whether it did. For Trellis's own scratch
    /// folders.
    ///
    /// # Errors
    /// [`FolderError`] if it cannot be moved.
    pub fn move_linked_to(
        &self,
        path: &RelPath,
        other: &Self,
        to: &str,
    ) -> Result<bool, FolderError> {
        let found = match resolve(&self.root, &path.as_text(), OFlags::PATH, Mode::empty()) {
            Ok(found) => File::from(found).metadata()?,
            // Nothing, or a link: nothing of the user's to keep.
            Err(_) => return Ok(false),
        };
        let own = found.uid() == rustix::process::geteuid().as_raw();
        if !found.is_file() || !own || found.nlink() < 2 {
            return Ok(false);
        }
        let (parent, name) = path.split()?;
        renameat(self.folder(&parent)?, name, &other.root, to)?;
        Ok(true)
    }

    /// Deletes everything in this folder but the plain file `file` in its folder `dir`, which
    /// stay. For Trellis's own scratch folders.
    ///
    /// Never follows a link. Goes no deeper than two folders at a time: what is further down is
    /// moved up first, so no nesting a program left can use up the stack or open files.
    ///
    /// # Errors
    /// [`FolderError`] if something cannot be deleted.
    pub fn clear_except(&self, dir: &str, file: &str) -> Result<(), FolderError> {
        let kept = self
            .identify(&RelPath(vec![dir.to_owned(), file.to_owned()]))
            .is_ok_and(|found| found.is_some());
        if kept {
            self.empty(&Self::enter(&self.root, dir)?, Some(file))?;
        }
        self.empty(&self.root, kept.then_some(dir))
    }

    /// Opens the folder `name` in `parent`, made accessible if it is not.
    fn enter(parent: &OwnedFd, name: impl Arg + Copy) -> Result<OwnedFd, FolderError> {
        let found = resolve(
            parent,
            name,
            OFlags::PATH | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        // The handle's own name: there is no way to change the mode without following links.
        let handle = format!("/proc/self/fd/{}", found.as_raw_fd());
        std::fs::set_permissions(handle, std::fs::Permissions::from_mode(0o700))?;
        resolve(parent, name, FOLDER, Mode::empty())
    }

    /// Deletes everything in `folder` but `keep`.
    fn empty(&self, folder: &OwnedFd, keep: Option<&str>) -> Result<(), FolderError> {
        for _ in 0..MAX_PASSES {
            let mut done = true;
            for name in names_in(folder)? {
                if keep.is_some_and(|keep| keep.as_bytes() == name.as_bytes()) {
                    continue;
                }
                match unlinkat(folder, &name, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => continue,
                    Err(Errno::ISDIR | Errno::PERM) => {}
                    Err(other) => return Err(other.into()),
                }
                let inside = Self::enter(folder, name.as_c_str())?;
                for deeper in names_in(&inside)? {
                    match unlinkat(&inside, &deeper, AtFlags::empty()) {
                        Ok(()) | Err(Errno::NOENT) => {}
                        Err(Errno::ISDIR | Errno::PERM) => {
                            // Moving a folder writes to it.
                            Self::enter(&inside, deeper.as_c_str())?;
                            let up = format!(".trellis-{:016x}.old", random()?);
                            renameat(&inside, &deeper, &self.root, up.as_str())?;
                            done = false;
                        }
                        Err(other) => return Err(other.into()),
                    }
                }
                unlinkat(folder, &name, AtFlags::REMOVEDIR)?;
            }
            if done {
                return Ok(());
            }
        }
        Err(FolderError::System(
            "too many folders in folders".to_owned(),
        ))
    }

    /// Replaces the file `path`, which must still be `expected`, in one step.
    ///
    /// # Errors
    /// [`FolderError::Changed`] if it is another file or another state of it by now.
    pub fn replace(
        &self,
        path: &RelPath,
        bytes: &[u8],
        expected: &FileId,
    ) -> Result<(), FolderError> {
        let (parent, name) = path.split()?;
        let folder = self.folder(&parent)?;
        let temporary = format!(".trellis-{:016x}.tmp", random()?);
        create_in(&folder, &temporary, bytes, expected.mode & 0o777)?;
        let done = self
            .still(path, expected)
            .and_then(|()| Ok(renameat(&folder, temporary.as_str(), &folder, name)?));
        if done.is_err() {
            let _ = unlinkat(&folder, temporary.as_str(), AtFlags::empty());
        }
        done
    }

    /// Deletes the file `path`, which must still be `expected`.
    ///
    /// # Errors
    /// [`FolderError::Changed`] if it is another file or another state of it by now.
    pub fn delete(&self, path: &RelPath, expected: &FileId) -> Result<(), FolderError> {
        let (parent, name) = path.split()?;
        let folder = self.folder(&parent)?;
        self.still(path, expected)?;
        Ok(unlinkat(&folder, name, AtFlags::empty())?)
    }

    /// Removes the name `path`, whatever file or link it is. For Trellis's own scratch folders.
    ///
    /// # Errors
    /// [`FolderError`] if it is there and cannot be removed.
    pub fn discard(&self, path: &RelPath) -> Result<(), FolderError> {
        let (parent, name) = path.split()?;
        match unlinkat(self.folder(&parent)?, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(errno.into()),
        }
    }

    fn still(&self, path: &RelPath, expected: &FileId) -> Result<(), FolderError> {
        match self.identify(path) {
            Ok(Some(now)) if now == *expected => Ok(()),
            _ => Err(FolderError::Changed),
        }
    }
}

fn create_in(folder: &OwnedFd, name: &str, bytes: &[u8], mode: u32) -> Result<(), FolderError> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
    let mut file = File::from(resolve(folder, name, flags, Mode::from_raw_mode(0o600))?);
    let written = file
        .write_all(bytes)
        .map_err(FolderError::from)
        .and_then(|()| Ok(fchmod(&file, Mode::from_raw_mode(mode))?));
    if written.is_err() {
        let _ = unlinkat(folder, name, AtFlags::empty());
    }
    written
}

/// The names in `folder`.
fn names_in(folder: &OwnedFd) -> Result<Vec<CString>, FolderError> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            names.push(entry.file_name().to_owned());
        }
    }
    Ok(names)
}

fn random() -> io::Result<u64> {
    let mut bytes = [0_u8; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

/// Whether `path` has a hidden folder in it.
pub(crate) fn has_hidden_part(path: &Path) -> bool {
    path.iter()
        .any(|part: &OsStr| part.as_bytes().starts_with(b"."))
}

#[cfg(test)]
#[path = "confined_tests.rs"]
mod tests;
