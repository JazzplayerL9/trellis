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

/// Refuses `dir` if someone else could rename it or swap in a symlink between our check and
/// our use: its parent must be owned by root or by us; if ours, not writable by others; and if
/// world-writable (like `/tmp`), it must be sticky so others cannot rename our entries.
fn verify_parent_cannot_swap(dir: &Path) -> io::Result<()> {
    const STICKY: u32 = 0o1000;
    let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    let meta = std::fs::metadata(parent)?;
    let me = current_euid()?;
    let mode = meta.mode();
    let why = if meta.uid() != 0 && meta.uid() != me {
        Some("is owned by another user")
    } else if meta.uid() == me && mode & 0o022 != 0 {
        Some("is writable by group/other")
    } else if mode & 0o002 != 0 && mode & STICKY == 0 {
        Some("is world-writable without the sticky bit")
    } else {
        None
    };
    why.map_or(Ok(()), |why| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing runtime directory {}: its parent {} {why}",
                dir.display(),
                parent.display()
            ),
        ))
    })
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
    fn foreign_owned_directory_is_refused() {
        // `/` is owned by root; unless the test runs as root it must be refused.
        if current_euid().is_ok_and(|uid| uid != 0) {
            assert!(verify_private_dir(Path::new("/")).is_err());
        }
    }
}
