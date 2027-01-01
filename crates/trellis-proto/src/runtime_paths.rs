//! Private per-user runtime directories and the supervisor socket location.
//!
//! Every Trellis daemon puts sockets, reload checkpoints, and trigger files under
//! `$XDG_RUNTIME_DIR` (a `0700` tmpfs owned by the user, created by `systemd-logind`).
//! When that variable is missing (for example a bare `seatd` TTY login) we fall back to
//! `/tmp/trellis-<uid>` — **never** a shared name like `/tmp/trellis-supervisor.sock`.
//!
//! `/tmp` is world-writable, so another local user could pre-create a directory or plant a
//! symlink there to hijack our socket or feed us a forged reload checkpoint (whose `argv` the
//! compositor would execute). [`ensure_private_dir`] and [`verify_private_dir`] therefore
//! refuse anything that is not a real directory owned by us with no group/other access.

use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

/// Returns the effective UID of this process (owner of `/proc/self`).
///
/// # Errors
/// Returns an I/O error if `/proc` is not mounted.
pub fn current_euid() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

/// Returns `$XDG_RUNTIME_DIR` if set and non-empty, otherwise `/tmp/trellis-<uid>`.
///
/// This only computes the path; call [`ensure_private_dir`] before writing into it.
///
/// # Errors
/// Returns an I/O error if the UID cannot be determined for the fallback path.
pub fn runtime_base_dir() -> io::Result<PathBuf> {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.trim().is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    Ok(PathBuf::from(format!("/tmp/trellis-{}", current_euid()?)))
}

/// Default `trellis-supervisor` IPC socket: `<runtime base>/trellis/supervisor.sock`.
///
/// # Errors
/// Returns an I/O error if the runtime base directory cannot be determined.
pub fn default_supervisor_socket_path() -> io::Result<PathBuf> {
    Ok(runtime_base_dir()?.join("trellis").join("supervisor.sock"))
}

/// Where the program called `name` writes what its pieces take, for `trellis-pieces`.
///
/// `<runtime base>/trellis/pieces/<name>.json`. Makes the folder; `None` if that fails, since
/// nothing depends on it.
#[must_use]
pub fn pieces_file(name: &str) -> Option<PathBuf> {
    let base = runtime_base_dir().ok()?;
    ensure_private_dir(&base).ok()?;
    let folder = base.join("trellis").join("pieces");
    ensure_private_dir(&folder).ok()?;
    Some(folder.join(name).with_extension("json"))
}

/// Creates `dir` (and missing parents) with mode `0700` if needed, then verifies it.
///
/// An existing directory we own with looser permissions is tightened to `0700`; one owned by
/// anyone else (or a symlink) is rejected by [`verify_private_dir`].
///
/// # Errors
/// Returns an I/O error if creation fails or the directory is not private to this user.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.is_dir() && meta.uid() == current_euid()? && meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    verify_private_dir(dir)
}

/// Takes the request at `path` away and returns what it says, as [`read_capped`].
///
/// It is moved before it is read. One written in the meantime stays where it is for the next
/// look; reading first and removing then would remove that one unread.
///
/// # Errors
/// If there is none, or as [`read_capped`]. An unreadable one is taken away too.
pub fn take_capped(path: &Path, limit: u64) -> io::Result<String> {
    let mut taken = path.as_os_str().to_owned();
    taken.push(".taken");
    let taken = PathBuf::from(taken);
    std::fs::rename(path, &taken)?;
    let text = read_capped(&taken, limit);
    if std::fs::remove_file(&taken).is_err() {
        // A folder under that name would stop every later request.
        let _ = std::fs::remove_dir(&taken);
    }
    text
}

/// Reads the regular file `path` of at most `limit` bytes.
///
/// It never waits: a named pipe or a device planted under that name is an error, not a program
/// that hangs until somebody writes to it.
///
/// # Errors
/// If it cannot be read, is longer, is no regular file or no UTF-8.
pub fn read_capped(path: &Path, limit: u64) -> io::Result<String> {
    use std::io::Read as _;
    let bad = |what: String| {
        let reason = format!("{} is {what}", path.display());
        io::Error::new(io::ErrorKind::InvalidData, reason)
    };
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = std::fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(bad("no regular file".to_owned()));
    }
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if u64::try_from(text.len()).map_or(true, |len| len > limit) {
        return Err(bad(format!("longer than {limit} bytes")));
    }
    Ok(text)
}

/// Writes `contents` to `dest` atomically with mode `0600`, creating the private parent
/// directory ([`ensure_private_dir`]) if needed.
///
/// # Errors
/// Returns an I/O error if the directory is not private or the file cannot be written.
pub fn write_private_atomic(dest: &Path, contents: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("path has no parent directory"))?;
    ensure_private_dir(parent)?;
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("path has no file name"))?;
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    // `create_new` (O_EXCL) never follows a planted symlink; the file is born `0600`.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    io::Write::write_all(&mut file, contents)?;
    drop(file);
    std::fs::rename(&tmp, dest)
}

/// Verifies `dir` is a real directory (not a symlink) owned by this user with no group or
/// other permission bits. Does not create anything.
///
/// # Errors
/// Returns [`io::ErrorKind::PermissionDenied`] describing the problem if the directory is
/// not private, or the underlying I/O error if it cannot be inspected.
pub fn verify_private_dir(dir: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    let reason = if !meta.file_type().is_dir() {
        Some("is not a directory (or is a symlink)")
    } else if meta.uid() != current_euid()? {
        Some("is owned by another user")
    } else if meta.mode() & 0o077 != 0 {
        Some("is accessible by group/other")
    } else {
        None
    };
    if let Some(why) = reason {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing runtime directory {}: it {why}", dir.display()),
        ));
    }
    verify_parent_cannot_swap(dir)
}

/// Refuses `dir` if anyone else could rename it, or any directory above it, and swap in
/// something of theirs between our check and our use (ssh `StrictModes`-style walk).
///
/// Every ancestor must be owned by root or by us, and must not be writable by group/other
/// unless it is sticky (like `/tmp`, where others cannot rename our entries). A symlinked
/// ancestor is only accepted if root owns the link itself (e.g. `/var/run -> /run`), and its
/// target must pass the same rules.
fn verify_parent_cannot_swap(dir: &Path) -> io::Result<()> {
    let me = current_euid()?;
    for ancestor in dir.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let link_meta = std::fs::symlink_metadata(ancestor)?;
        if link_meta.file_type().is_symlink() && link_meta.uid() != 0 {
            return Err(refuse(dir, ancestor, "is a symlink not owned by root"));
        }
        let meta = std::fs::metadata(ancestor)?;
        if let Some(why) = unsafe_ancestor_reason(meta.uid(), meta.mode(), me) {
            return Err(refuse(dir, ancestor, why));
        }
    }
    Ok(())
}

/// Why a directory with owner `uid` and `mode` could let someone else swap our entries.
const fn unsafe_ancestor_reason(uid: u32, mode: u32, me: u32) -> Option<&'static str> {
    const STICKY: u32 = 0o1000;
    if uid != 0 && uid != me {
        Some("is owned by another user")
    } else if mode & 0o022 != 0 && mode & STICKY == 0 {
        Some("is writable by group/other without the sticky bit")
    } else {
        None
    }
}

fn refuse(dir: &Path, ancestor: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "refusing runtime directory {}: {} {why}",
            dir.display(),
            ancestor.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("trellis-rp-{label}-{}", std::process::id()))
    }

    #[test]
    fn ensure_creates_0700_and_tightens_our_own_loose_dir() -> io::Result<()> {
        let dir = scratch("tighten");
        let _ = std::fs::remove_dir_all(&dir);
        ensure_private_dir(&dir)?;
        assert_eq!(std::fs::metadata(&dir)?.mode() & 0o777, 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
        assert!(verify_private_dir(&dir).is_err(), "0755 must not verify");
        ensure_private_dir(&dir)?;
        assert_eq!(std::fs::metadata(&dir)?.mode() & 0o777, 0o700);
        std::fs::remove_dir_all(&dir)
    }

    #[test]
    fn symlinked_or_non_directory_paths_are_refused() -> io::Result<()> {
        let real = scratch("real");
        let link = scratch("link");
        let file = scratch("file");
        let _ = std::fs::remove_dir_all(&real);
        let _ = std::fs::remove_file(&link);
        ensure_private_dir(&real)?;
        std::os::unix::fs::symlink(&real, &link)?;
        std::fs::write(&file, b"x")?;
        assert!(
            verify_private_dir(&link).is_err(),
            "a symlink must be refused"
        );
        assert!(
            ensure_private_dir(&link).is_err(),
            "ensure must not follow a symlink"
        );
        assert!(
            verify_private_dir(&file).is_err(),
            "a regular file must be refused"
        );
        std::fs::remove_file(&link)?;
        std::fs::remove_file(&file)?;
        std::fs::remove_dir_all(&real)
    }

    #[test]
    fn directory_inside_a_swappable_parent_is_refused() -> io::Result<()> {
        let parent = scratch("loose-parent");
        let _ = std::fs::remove_dir_all(&parent);
        let child = parent.join("trellis");
        ensure_private_dir(&child)?;
        // Our own parent, writable by others: someone could rename `child` and plant a symlink.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777))?;
        assert!(
            verify_private_dir(&child).is_err(),
            "swappable parent must be refused"
        );
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))?;
        assert!(verify_private_dir(&child).is_ok());
        std::fs::remove_dir_all(&parent)
    }

    #[test]
    fn directory_reached_through_a_user_owned_symlink_is_refused() -> io::Result<()> {
        let real = scratch("real-base");
        let link = scratch("link-base");
        let _ = std::fs::remove_dir_all(&real);
        let _ = std::fs::remove_file(&link);
        ensure_private_dir(&real.join("trellis"))?;
        std::os::unix::fs::symlink(&real, &link)?;
        // Another user could swap such a link in sticky /tmp between check and bind/connect.
        assert!(verify_private_dir(&link.join("trellis")).is_err());
        assert!(verify_private_dir(&real.join("trellis")).is_ok());
        std::fs::remove_file(&link)?;
        std::fs::remove_dir_all(&real)
    }

    #[test]
    fn ancestor_rules_cover_group_writable_and_foreign_owners() {
        let me = 1000;
        assert_eq!(
            unsafe_ancestor_reason(0, 0o755, me),
            None,
            "root 0755 like /run/user"
        );
        assert_eq!(unsafe_ancestor_reason(0, 0o1777, me), None, "sticky /tmp");
        assert_eq!(
            unsafe_ancestor_reason(me, 0o700, me),
            None,
            "own private dir"
        );
        assert!(
            unsafe_ancestor_reason(0, 0o775, me).is_some(),
            "root:group 0775"
        );
        assert!(
            unsafe_ancestor_reason(me, 0o777, me).is_some(),
            "own world-writable"
        );
        assert!(
            unsafe_ancestor_reason(4242, 0o700, me).is_some(),
            "someone else's"
        );
    }

    #[test]
    fn foreign_owned_directory_is_refused() {
        // `/` is owned by root; unless the test runs as root it must be refused.
        if current_euid().is_ok_and(|uid| uid != 0) {
            assert!(verify_private_dir(Path::new("/")).is_err());
        }
    }

    #[test]
    fn a_request_is_taken_away_whatever_it_is() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-take-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("x.request");
        assert!(take_capped(&path, 10).is_err(), "there is none");
        std::fs::create_dir(&path)?;
        assert!(take_capped(&path, 10).is_err(), "a folder");
        std::fs::write(&path, "too long for it")?;
        assert!(take_capped(&path, 10).is_err());
        std::fs::write(&path, "next")?;
        assert_eq!(take_capped(&path, 10)?, "next");
        assert_eq!(std::fs::read_dir(&dir)?.count(), 0);
        std::fs::remove_dir_all(&dir)
    }
}
