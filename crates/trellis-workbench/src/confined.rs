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

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, fchmod, mkdirat, openat2, renameat,
    statat, unlinkat,
};
use rustix::io::Errno;

/// Longest path accepted, in bytes.
const MAX_PATH_BYTES: usize = 1024;

/// Most parts in a path.
const MAX_DEPTH: usize = 32;

/// How often a lookup is repeated when the kernel says the folder changed under it.
const RETRIES: usize = 16;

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
    /// path.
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

fn resolve(dir: impl AsFd, path: &str, flags: OFlags, mode: Mode) -> Result<OwnedFd, FolderError> {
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
            at = match resolve(&at, part, FOLDER, Mode::empty()) {
                Err(FolderError::Missing) => {
                    match mkdirat(&at, part.as_str(), Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(errno) => return Err(errno.into()),
                    }
                    resolve(&at, part, FOLDER, Mode::empty())?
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
        let (parent, name) = path.split()?;
        let folder = self.make_folders(&parent)?;
        create_in(&folder, name, bytes, 0o644)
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
