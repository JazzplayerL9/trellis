//! The private folder memory lives in, and the only code that reads or writes it.
//!
//! # Rules
//! * The folder is `0700` and every file `0600`, owned by this user. Looser permissions are
//!   tightened when found; another owner is an error.
//! * No symbolic link is followed at the folder or at a file: both are opened with
//!   `O_NOFOLLOW`, and files are opened *relative to the folder's descriptor* (`openat`), so
//!   swapping the folder for a link between two steps changes nothing. Only regular files are
//!   read. The folders *above* the memory folder (`~/.local/state`, ...) are the user's own
//!   and are followed as usual.
//! * A write goes to a new temporary file (`O_EXCL`), is flushed to disk, and replaces the
//!   old file with one `rename`, so a crash leaves either the old or the new contents.
//! * One process changes memory at a time ([`PrivateDir::lock`], `flock` on the folder).
//! * Reads are capped, so a huge file is refused rather than loaded.
//!
//! # Research
//! The pattern (`openat` + `O_NOFOLLOW`, temporary file + `fsync` + `rename`) is the usual
//! one for private state: it is what `systemd`'s `write_string_file_atomic` and the
//! `openat2(2)`/`open(2)` manual pages describe, and what OpenSSH's refusal of loosely
//! permitted key files guards. Nothing here follows a specific implementation.

use std::io::{self, Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::time::Duration;

use rustix::fs::{
    AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, fchmod, flock, fstat, fsync, open,
    openat, renameat, unlinkat,
};
use rustix::io::Errno;

/// How long [`PrivateDir::lock`] waits for another process to finish.
const LOCK_WAIT: Duration = Duration::from_secs(3);

/// A folder only this user can read, held open.
#[derive(Debug)]
pub struct PrivateDir {
    fd: OwnedFd,
}

fn other(message: &str) -> io::Error {
    io::Error::other(message.to_owned())
}

/// Checks that the open file `fd` belongs to this user, and takes away any access for
/// others, leaving at most `mode`.
fn make_private(fd: &OwnedFd, mode: Mode) -> io::Result<rustix::fs::Stat> {
    let stat = fstat(fd)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(other("it belongs to another user"));
    }
    if Mode::from_raw_mode(stat.st_mode).intersects(Mode::RWXG | Mode::RWXO) {
        fchmod(fd, mode)?;
    }
    Ok(stat)
}

impl PrivateDir {
    /// Opens the folder at `path`. With `create` it (and its parents) are made when missing;
    /// without, a missing folder is `Ok(None)`, and nothing is written.
    ///
    /// # Errors
    /// The I/O error if it cannot be made or opened, is a symbolic link (`ELOOP`) or not a
    /// folder (`ENOTDIR`), or belongs to another user.
    pub fn open(path: &Path, create: bool) -> io::Result<Option<Self>> {
        if create {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)?;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match open(path, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        make_private(&fd, Mode::RWXU)?;
        Ok(Some(Self { fd }))
    }

    /// Waits until no other process holds the folder, then holds it until `self` is dropped.
    ///
    /// # Errors
    /// The I/O error, or a timeout after a few seconds of waiting.
    pub fn lock(&self) -> io::Result<()> {
        let started = std::time::Instant::now();
        loop {
            match flock(&self.fd, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(()),
                Err(Errno::WOULDBLOCK | Errno::INTR) if started.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(Errno::WOULDBLOCK) => {
                    return Err(other("another program is changing the memory"));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// The contents of the regular file `name`, or `None` if there is none.
    ///
    /// # Errors
    /// The I/O error if it is a symbolic link, not a regular file, another user's, longer
    /// than `max` bytes, or cannot be read.
    pub fn read(&self, name: &str, max: u64) -> io::Result<Option<Vec<u8>>> {
        // Non-blocking, so that a FIFO put in its place cannot hang the open.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fd = match openat(&self.fd, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let stat = make_private(&fd, Mode::RUSR | Mode::WUSR)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(other("it is not a regular file"));
        }
        if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > max {
            return Err(other("it is too large"));
        }
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take(max.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max {
            return Err(other("it is too large"));
        }
        Ok(Some(bytes))
    }

    /// Replaces the file `name` with `bytes` (see the module rules).
    ///
    /// # Errors
    /// The I/O error; the old file is then unchanged.
    pub fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let tmp = format!(".{name}.{}.tmp", std::process::id());
        // Left by a run that died mid-write; `O_EXCL` below would refuse it.
        let _ = unlinkat(&self.fd, &tmp, AtFlags::empty());
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(&self.fd, &tmp, flags, Mode::RUSR | Mode::WUSR)?;
        // The mode given to `open` is cut by the umask but never widened; make it exact.
        fchmod(&fd, Mode::RUSR | Mode::WUSR)?;
        let mut file = std::fs::File::from(fd);
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| Ok(renameat(&self.fd, &tmp, &self.fd, name)?));
        if written.is_err() {
            let _ = unlinkat(&self.fd, &tmp, AtFlags::empty());
        }
        written?;
        // The new name is durable once the folder is flushed; not every filesystem can.
        let _ = fsync(&self.fd);
        Ok(())
    }

    /// Removes the temporary files of [`Self::write`] (`.NAME.PID.tmp`) that runs which died
    /// mid-write left behind; they can hold what the file held then.
    ///
    /// # Errors
    /// The I/O error if the folder cannot be listed or a file cannot be removed.
    pub fn remove_temporaries(&self) -> io::Result<()> {
        let names: Vec<String> = Dir::read_from(&self.fd)?
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned).ok())
            .filter(|name| {
                name.starts_with('.') && Path::new(name).extension().is_some_and(|e| e == "tmp")
            })
            .collect();
        for name in names {
            self.remove(&name)?;
        }
        Ok(())
    }

    /// Removes the file `name`. `Ok(false)` if there was none.
    ///
    /// # Errors
    /// The I/O error if it exists but cannot be removed.
    pub fn remove(&self, name: &str) -> io::Result<bool> {
        match unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::PathBuf;

    use super::*;

    pub type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A temporary folder that is removed again.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> io::Result<Self> {
            let dir = std::env::temp_dir()
                .join(format!("trellis-ai-memory-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> io::Result<u32> {
        Ok(std::fs::metadata(path)?.mode() & 0o7777)
    }

    #[test]
    fn the_folder_and_its_files_are_private_and_writes_replace() -> TestResult {
        let temp = Temp::new("private")?;
        let path = temp.0.join("a/memory");
        assert!(PrivateDir::open(&path, false)?.is_none());
        assert!(!path.exists(), "looking does not create");
        let dir = PrivateDir::open(&path, true)?.ok_or("no folder")?;
        assert_eq!(mode(&path)?, 0o700);
        assert_eq!(dir.read("m.toml", 100)?, None);
        dir.write("m.toml", b"one")?;
        assert_eq!(mode(&path.join("m.toml"))?, 0o600);
        dir.write("m.toml", b"two")?;
        assert_eq!(dir.read("m.toml", 100)?.as_deref(), Some(&b"two"[..]));
        let names: Vec<_> = std::fs::read_dir(&path)?
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(names, ["m.toml"], "no temporary file is left");
        assert!(dir.remove("m.toml")?);
        assert!(!dir.remove("m.toml")?);
        Ok(())
    }

    #[test]
    fn loose_permissions_are_tightened() -> TestResult {
        let temp = Temp::new("loose")?;
        let path = temp.0.join("memory");
        std::fs::create_dir(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        std::fs::write(path.join("m.toml"), b"x")?;
        std::fs::set_permissions(path.join("m.toml"), std::fs::Permissions::from_mode(0o644))?;
        let dir = PrivateDir::open(&path, false)?.ok_or("no folder")?;
        assert_eq!(mode(&path)?, 0o700);
        assert_eq!(dir.read("m.toml", 100)?.as_deref(), Some(&b"x"[..]));
        assert_eq!(mode(&path.join("m.toml"))?, 0o600);
        Ok(())
    }

    #[test]
    fn symbolic_links_are_never_followed() -> TestResult {
        let temp = Temp::new("links")?;
        let real = temp.0.join("real");
        std::fs::create_dir(&real)?;
        std::fs::write(real.join("secret"), b"not yours")?;
        // The folder itself is a link.
        let linked = temp.0.join("linked");
        std::os::unix::fs::symlink(&real, &linked)?;
        assert!(PrivateDir::open(&linked, false).is_err());
        assert!(PrivateDir::open(&linked, true).is_err());
        // A file in it is a link: not read, and a write replaces the link, not its target.
        let path = temp.0.join("memory");
        let dir = PrivateDir::open(&path, true)?.ok_or("no folder")?;
        std::os::unix::fs::symlink(real.join("secret"), path.join("m.toml"))?;
        assert!(dir.read("m.toml", 100).is_err());
        dir.write("m.toml", b"mine")?;
        assert_eq!(std::fs::read(real.join("secret"))?, b"not yours");
        assert!(!std::fs::symlink_metadata(path.join("m.toml"))?.is_symlink());
        assert_eq!(dir.read("m.toml", 100)?.as_deref(), Some(&b"mine"[..]));
        // A link where the temporary file goes is removed, not written through.
        let planted = path.join(format!(".m.toml.{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(real.join("secret"), &planted)?;
        dir.write("m.toml", b"again")?;
        assert_eq!(std::fs::read(real.join("secret"))?, b"not yours");
        Ok(())
    }

    #[test]
    fn only_small_regular_files_are_read() -> TestResult {
        let temp = Temp::new("regular")?;
        let path = temp.0.join("memory");
        let dir = PrivateDir::open(&path, true)?.ok_or("no folder")?;
        std::fs::create_dir(path.join("m.toml"))?;
        assert!(dir.read("m.toml", 100).is_err());
        dir.write("big", &[b'x'; 101])?;
        assert!(dir.read("big", 100).is_err());
        assert_eq!(dir.read("big", 101)?.map(|b| b.len()), Some(101));
        // A file where the folder should be.
        std::fs::write(temp.0.join("file"), b"")?;
        assert!(PrivateDir::open(&temp.0.join("file"), false).is_err());
        Ok(())
    }

    #[test]
    fn a_second_holder_waits_and_then_gives_up() -> TestResult {
        let temp = Temp::new("lock")?;
        let path = temp.0.join("memory");
        let first = PrivateDir::open(&path, true)?.ok_or("no folder")?;
        first.lock()?;
        let second = PrivateDir::open(&path, false)?.ok_or("no folder")?;
        let started = std::time::Instant::now();
        assert!(second.lock().is_err());
        assert!(started.elapsed() >= LOCK_WAIT);
        drop(first);
        second.lock()?;
        Ok(())
    }
}
